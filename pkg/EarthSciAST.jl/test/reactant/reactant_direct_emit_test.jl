# The COMPILED backend: direct StableHLO emission from the compiled tree-walk IR
# (ext/reactant_direct/), against the interpreter.
#
# Part of the Reactant suite (test/reactant/runtests.jl, its own environment).
# Standalone, from the repository root once that environment is set up:
#
#     julia --project=pkg/EarthSciAST.jl/test/reactant pkg/EarthSciAST.jl/test/reactant/reactant_direct_emit_test.jl
#
# Set `ESM_DIRECT_EMIT_DUMP_DIR=<dir>` to also write the raw (`optimize=false`)
# StableHLO modules collected by the comparison helper to `<dir>/<fixture>.direct.mlir`.
#
# WHAT IS ASSERTED.
#
#   NUMERICAL AGREEMENT with the in-place interpreter `f!` (and with the
#   out-of-place `f`, which is bit-identical to it), at the fixture's `u0` and at
#   deterministic perturbations of `u` and `t`, to `rtol = 1e-12`. NOT `==`: the
#   tolerance classes of tests/conformance/compiled_rhs/README.md are the
#   contract, XLA is free to reassociate, and `stablehlo.power` is not Julia's
#   `^`. Five shapes are covered — the conformance fixture, a reaction–diffusion
#   model (state, parameters, literal-exponent `^`, ghost-boundary kernels), a
#   LIVE FORCING model through the buffers argument, a template-call model,
#   and `log10`.
#
#   THE HARD-ERROR PATH. A model the emitter cannot lower raises
#   `DirectEmitError`, and the message names the construct AND the rule it came
#   from. Three refusals are pinned: an operator with no StableHLO form, the
#   three-argument call on a live-forcing model, and a host (untraced) call.
#
#   THE OP CENSUS pins the emitted IR where the assertion is structural
#   ("one constant per distinct literal", "no `dynamic_update_slice`").

using Test
using EarthSciAST
using Reactant
using JSON3

include("../testutils.jl")  # TESTUTILS_REPO_ROOT

const ESM_DE = EarthSciAST
const RX_DE = Reactant
const EXT_DE = Base.get_extension(EarthSciAST, :EarthSciASTReactantExt)
@assert EXT_DE !== nothing "the Reactant extension did not load"

# ---- document builders -------------------------------------------------------

_de_Dt(v) = Dict{String, Any}("op" => "D", "args" => Any[v], "wrt" => "t")
_de_ix(v, i...) = Dict{String, Any}("op" => "index", "args" => Any[v, i...])
_de_o(o, a...) = Dict{String, Any}("op" => o, "args" => Any[a...])
_de_cst(v) = Dict{String, Any}("op" => "const", "value" => v)
_de_ao(e) = Dict{String, Any}(
    "op" => "faq", "output_idx" => Any["i"],
    "ranges" => Dict{String, Any}("i" => Dict{String, Any}("from" => "n")),
    "args" => Any[], "expr" => e
)
_de_doc(name, vars, eqs; index_sets = nothing) = begin
    d = Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict{String, Any}("name" => name),
        "models" => Dict{String, Any}(
            "M" => Dict{String, Any}(
                "variables" => vars, "equations" => eqs
            )
        )
    )
    index_sets === nothing || (d["index_sets"] = index_sets)
    d
end
_de_nset(N) = Dict{String, Any}("n" => Dict{String, Any}("kind" => "interval", "size" => N))
# A state starts at 0 unless the caller gives a `default`.
_de_state(; kw...) = Dict{String, Any}(
    "type" => "unknown", "default" => 0.0,
    (String(k) => v for (k, v) in kw)...
)
_de_param(v) = Dict{String, Any}("type" => "parameter", "default" => v)

# 1-D reaction–diffusion: the stencil GATHER, a boundary const vector, the
# hoisted invariant `exp(-Ea/T)`, the literal-exponent `c[i]^2`, and the
# degenerate single-cell boundary kernels.
function _de_rd(N)
    stencil = _de_o(
        "+", _de_o(
            "-", _de_ix("c", _de_o("-", "i", 1.0)),
            _de_o("*", 2.0, _de_ix("c", "i"))
        ),
        _de_ix("c", _de_o("+", "i", 1.0))
    )
    rate = _de_o("*", "k_rxn", _de_o("exp", _de_o("neg", _de_o("/", "Ea", "T"))))
    return _de_doc(
        "RD",
        Dict{String, Any}(
            "c" => _de_state(shape = Any["n"]), "k_diff" => _de_param(0.1),
            "k_rxn" => _de_param(0.3), "Ea" => _de_param(50.0),
            "T" => _de_param(300.0)
        ),
        Any[
            Dict{String, Any}(
                "lhs" => _de_ao(_de_Dt(_de_ix("c", "i"))),
                "rhs" => _de_ao(
                    _de_o(
                        "-", _de_o("*", "k_diff", stencil),
                        _de_o("*", rate, _de_o("^", _de_ix("c", "i"), 2.0))
                    )
                )
            ),
        ];
        index_sets = _de_nset(N)
    )
end

# `D(c[i]) = -k*c[i] + wind[i]`, `wind` a LIVE forcing buffer bound by reference
# through `param_arrays` — the discrete-cadence loader channel.
function _de_forced(N)
    body = _de_o(
        "+", _de_o("*", -1.0, _de_o("*", "k", _de_ix("c", "i"))),
        _de_ix("wind", "i")
    )
    return _de_doc(
        "F", Dict{String, Any}(
            "c" => _de_state(shape = Any["n"]),
            "k" => _de_param(0.5)
        ),
        Any[
            Dict{String, Any}(
                "lhs" => _de_ao(_de_Dt(_de_ix("c", "i"))),
                "rhs" => _de_ao(body)
            ),
        ];
        index_sets = _de_nset(N)
    )
end

# The hard-error fixture. A well-formed document cannot reach `_de_op`'s
# refusals: the ladder covers every operator the registry gives a shape, and the
# build refuses an operand count outside the registry arity before any back end
# sees the node (`_check_op_arity`). So the fixture builds `neg(y / 2)` and the
# test then gives the compiled `/` node a third operand (`_de_malform_divide!`),
# the malformed IR the emitter's registry arity check exists for. What the test
# is about is unchanged: the message must name the construct in the IR's own
# vocabulary AND the rule it came from.
function _de_unsupported_op()
    return _de_doc(
        "U", Dict{String, Any}("y" => _de_state(default = 2.0)),
        Any[
            Dict{String, Any}(
                "lhs" => _de_Dt("y"),
                "rhs" => _de_o("neg", _de_o("/", "y", 2.0))
            ),
        ]
    )
end

# Give every compiled two-operand `/` node reachable from `x` (a `_Node` or a
# lane-batched node; both carry `op` and `children`) a third operand, a copy of
# its second.
function _de_malform_divide!(x, seen = IdDict{Any, Nothing}())
    (isbits(x) || x isa Module || x isa DataType || haskey(seen, x)) && return 0
    seen[x] = nothing
    n = 0
    T = typeof(x)
    if isstructtype(T) && hasfield(T, :op) && hasfield(T, :children) &&
            getfield(x, :op) === :/ && getfield(x, :children) isa AbstractVector &&
            length(getfield(x, :children)) == 2
        ch = getfield(x, :children)
        push!(ch, ch[2])
        n += 1
    end
    if x isa Union{AbstractArray, Tuple, NamedTuple}
        for v in x
            n += _de_malform_divide!(v, seen)
        end
    elseif x isa AbstractDict
        for (k, v) in x
            n += _de_malform_divide!(k, seen) + _de_malform_divide!(v, seen)
        end
    elseif isstructtype(T)
        for f in fieldnames(T)
            isdefined(x, f) && (n += _de_malform_divide!(getfield(x, f), seen))
        end
    end
    return n
end

# `log10`, which the ladder lowers as `log(x)/ln(10)`.
function _de_log10doc()
    vars = Dict{String, Any}(
        "k_log" => _de_param(2.0),
        "lg" => _de_state(default = 5.0)
    )
    eqs = Any[
        Dict{String, Any}(
            "lhs" => _de_Dt("lg"),
            "rhs" => _de_o("*", "k_log", _de_o("log10", "lg"))
        ),
    ]
    return _de_doc("LG", vars, eqs)
end

# `erf`, `erfc` and `loggamma` lower to CHLO; `gamma` has no opcode.
function _de_specialdoc()
    vars = Dict{String, Any}(
        "k_sf" => _de_param(0.5),
        "e" => _de_state(default = 0.75)
    )
    eqs = Any[
        Dict{String, Any}(
            "lhs" => _de_Dt("e"),
            "rhs" => _de_o(
                "*", "k_sf",
                _de_o(
                    "+", _de_o("erf", "e"), _de_o("erfc", "e"),
                    _de_o("loggamma", _de_o("+", "e", 2.0))
                )
            )
        ),
    ]
    d = _de_doc("SF", vars, eqs)
    d["esm"] = "2.6.0"      # the special functions arrive at 2.6.0
    return d
end

function _de_gammadoc()
    d = _de_doc(
        "G", Dict{String, Any}("y" => _de_state(default = 2.0)),
        Any[Dict{String, Any}("lhs" => _de_Dt("y"), "rhs" => _de_o("gamma", "y"))]
    )
    d["esm"] = "2.6.0"
    return d
end

# ---- harness -----------------------------------------------------------------

_de_dev(p::NamedTuple) = NamedTuple{keys(p)}(map(RX_DE.ConcreteRNumber, values(p)))
_de_dev(::Nothing) = nothing

_de_ip(f!, u, p, t) = (du = zero(u); f!(du, u, p, t); du)

# `@compile` runs the emission inside its own machinery, which may wrap what the
# trace threw. Dig the `DirectEmitError` out of whatever came back — with the
# SAME helper `esm_problem(…; compiler = :xla)` uses — so a test can assert on
# its FIELDS (construct, rule) and not on a rendered string.
_de_unwrap(e) = EarthSciAST._find_direct_emit_error(e)
_de_seed(n) = [0.6sin(0.7k) - 0.15 for k in 1:n]

# Count `stablehlo.<op>` / `chlo.<op>` occurrences in a printed module. An
# operation's own attribute (`#stablehlo.gather<…>`) is not another operation.
function _de_census(modstr::AbstractString)
    c = Dict{String, Int}()
    for m in eachmatch(r"(?<!#)\b(?:stablehlo|chlo)\.([a-z_0-9]+)", modstr)
        k = m.captures[1]
        c[k] = get(c, k, 0) + 1
    end
    return c
end

# Every gather index constant in a printed module, as its literal contents.
# `stablehlo.constant dense<…> : tensor<Lx1xi32>` — rank 2 with a trailing 1 is
# the gather's start-index shape and nothing else emits it.
function _de_index_constants(modstr::AbstractString)
    out = String[]
    for ln in eachsplit(modstr, '\n')
        occursin("stablehlo.constant", ln) || continue
        occursin(r"tensor<\d+x1xi(?:32|64)>", ln) || continue
        i = findfirst("dense<", ln)
        j = findlast("> :", ln)
        (i === nothing || j === nothing) && continue
        push!(out, ln[(last(i) + 1):(first(j) - 1)])
    end
    return out
end

function _de_print_census(label, c)
    println("  op census — ", label, " (", sum(values(c)), " ops):")
    for k in sort!(collect(keys(c)))
        println("    ", rpad(k, 24), c[k])
    end
    return
end

_de_dumpdir() = get(ENV, "ESM_DIRECT_EMIT_DUMP_DIR", "")

function _de_dump(name, which, modstr)
    d = _de_dumpdir()
    isempty(d) && return
    mkpath(d)
    return write(joinpath(d, "$(name).$(which).mlir"), modstr)
end

# Compare direct emission against the interpreter at a list of (u, t) samples.
# `buffers === nothing` uses the three-argument form; otherwise the explicit
# buffers form, with the SAME host buffers the interpreter reads.
function _de_compare(
        name, fo, fi!, p, samples; buffers = nothing, rtol = 1.0e-12,
        census = !isempty(_de_dumpdir()), options = EXT_DE.DirectEmitOptions(),
        var_map = nothing
    )
    d = EXT_DE.direct_rhs(fo; options, var_map)
    callee = buffers === nothing ? d : EXT_DE.direct_rhs_with_buffers(d)
    pr = _de_dev(p)
    u1, t1 = samples[1]
    ur = RX_DE.ConcreteRArray(copy(u1))
    tr = RX_DE.ConcreteRNumber(t1)
    compiled = buffers === nothing ?
        (RX_DE.@compile sync = true callee(ur, pr, tr)) :
        (RX_DE.@compile sync = true callee(ur, pr, tr, buffers))
    println("  direct-emission tallies (", name, "): ", d.stats)
    rows = Tuple{String, Float64, Float64, Float64}[]
    for (u, t) in samples
        du_i = _de_ip(fi!, u, p, t)
        uu = RX_DE.ConcreteRArray(copy(u)); tt = RX_DE.ConcreteRNumber(t)
        du_d = Array(
            buffers === nothing ? compiled(uu, pr, tt) :
                compiled(uu, pr, tt, buffers)
        )
        aerr = maximum(abs.(du_d .- du_i))
        rerr = maximum(abs.(du_d .- du_i) ./ max.(abs.(du_i), 1.0e-300))
        # The sample LABEL, not the sample: a 343-cell state printed in full is
        # three screens of log for one row.
        head = repr(round.(u[1:min(end, 4)]; sigdigits = 3))
        push!(
            rows, (
                string(
                    "t=", t, " u[1:", min(length(u), 4), "]=", head,
                    length(u) > 4 ? " …($(length(u)))" : ""
                ),
                aerr, rerr, maximum(abs.(du_i)),
            )
        )
        @test isapprox(du_d, du_i; rtol = rtol, atol = 0.0)
    end
    println("  numerical comparison (", name, "):")
    println(
        "    ", rpad("sample", 44), rpad("max |Δ|", 14), rpad("max rel", 14),
        "max |ref|"
    )
    for (s, a, r, m) in rows
        println("    ", rpad(s, 44), rpad(string(a), 14), rpad(string(r), 14), m)
    end
    census || return (d, Dict{String, Int}(), compiled)
    # Retrace the raw module for structural assertions or an explicit IR dump.
    mod_direct = buffers === nothing ?
        repr(RX_DE.@code_hlo optimize = false callee(ur, pr, tr)) :
        repr(RX_DE.@code_hlo optimize = false callee(ur, pr, tr, buffers))
    _de_dump(name, "direct", mod_direct)
    cd_ = _de_census(mod_direct)
    _de_print_census("direct (raw)", cd_)
    return (d, cd_, compiled)
end

# ---- staggered prefix-scan fixtures -----------------------------------------
# `c` on the n+1 nodes, terms on the n centres. `u` is held fixed so the
# equation under test owns `c` alone, and the fold lands on `du`.
function _de_scan_stag(n::Int; reduce = "+")
    vars = Dict(
        "u" => ESM_DE.ModelVariable(ESM_DE.UnknownVariable; default = 0.0),
        "c" => ESM_DE.ModelVariable(ESM_DE.UnknownVariable; default = 0.0)
    )
    rhs = ESM_DE.OpExpr(
        "faq", ESM_DE.ASTExpr[]; output_idx = Any["i"],
        expr_body = _idx("u", _v("j")),
        ranges = Dict("i" => [1, n + 1], "j" => [1, n]), reduce = reduce,
        filter = _op("<", _v("j"), _v("i"))
    )
    return ESM_DE.Model(
        vars, [
            ESM_DE.Equation(_ao1(_Didx("c", _v("i")), "i", 1, n + 1), rhs),
            ESM_DE.Equation(
                _ao1(_Didx("u", _v("i")), "i", 1, n),
                _ao1(_n(0.0), "i", 1, n)
            ),
        ]
    )
end

# The same staggered scan as a MATERIALIZED ARRAY OBSERVED's fill, which is
# the shape ReSEACT actually carries: `Mz` is an array observed, so its
# aggregate is evaluated once per call into a buffer above the ODE state
# (`_unwrap_identity_gather` lifts the fill's identity gather so the scan is
# detected), and the uncovered node is a slot of the EXTENDED map rather
# than of `du`. `D(u[i]) = Mz[i+1] - Mz[i]` reads the buffer at two distinct
# index expressions, which is what keeps `Mz` materialized.
function _de_scan_stag_obs(n::Int)
    isets = Dict(
        "lev" => ESM_DE.IndexSet("interval"; size = n),
        "levn" => ESM_DE.IndexSet("interval"; size = n + 1)
    )
    agg_lev(body) = ESM_DE.OpExpr(
        "faq", ESM_DE.ASTExpr[];
        output_idx = Any["i"], expr_body = body,
        ranges = Dict{String, Any}("i" => ESM_DE.IndexSetRef("lev"))
    )
    mz = ESM_DE.OpExpr(
        "faq", ESM_DE.ASTExpr[]; output_idx = Any["ke"],
        expr_body = _op("*", _v("w"), _idx("u", _v("k"))),
        ranges = Dict{String, Any}(
            "ke" => ESM_DE.IndexSetRef("levn"),
            "k" => ESM_DE.IndexSetRef("lev")
        ),
        reduce = "+", filter = _op("<", _v("k"), _v("ke"))
    )
    vars = Dict(
        "u" => ESM_DE.ModelVariable(ESM_DE.UnknownVariable; default = 0.0, shape = ["lev"]),
        "Mz" => ESM_DE.ModelVariable(ESM_DE.UnknownVariable; default = 0.0, shape = ["levn"]),
        "w" => ESM_DE.ModelVariable(ESM_DE.ParameterVariable; default = 0.75)
    )
    eqs = [
        ESM_DE.Equation(_v("Mz"), mz),
        ESM_DE.Equation(
            agg_lev(_Didx("u", _v("i"))),
            agg_lev(
                _op(
                    "-", _idx("Mz", _op("+", _v("i"), _i(1))),
                    _idx("Mz", _v("i"))
                )
            )
        ),
    ]
    return ESM_DE.Model(vars, eqs), isets
end

# ---- the lane-batched scalar surface -------------------------
#
# The shape that surface exists for: a mass-weighted halo tent. Per OUTPUT CELL one `_NK_CONTRACTION_LOOP` whose body
# reads the state at a loop-var-dependent slot (`_NK_STATE_GATHER`) times a
# per-cell frozen weight (`_NK_CONST_GATHER`). Every output cell is congruent,
# so the whole surface is ONE group of `NI*NJ` lanes — and each of the tent's
# `M*M` iterations is one whole-lane read instead of one one-element slice per
# cell. `NI = NJ = 6` because the read cost model wants at least eight pieces
# before it prefers a gather: at four lanes there is nothing to decide. `M = 7`
# because the per-cell loop takes the tent only when it has more terms than the
# output has cells (`M*M > NI*NJ`, see `_de_halo_build`); a shorter tent is the
# affine tier's, compiled once for the whole array, and leaves nothing to batch.
function _de_halo(; NI = 6, NJ = 6, M = 7)
    NQ = max(NI, NJ) + M - 1
    W = [
        [
            [[Float64((i + 2j + 3k + 5l) % 7) for l in 1:M] for k in 1:M]
                for j in 1:NJ
        ] for i in 1:NI
    ]
    donor(a, b) = Dict{String, Any}(
        "op" => "-",
        "args" => Any[Dict{String, Any}("op" => "+", "args" => Any[a, b]), 1]
    )
    agg = Dict{String, Any}(
        "op" => "faq", "semiring" => "sum_product", "args" => Any[],
        "output_idx" => Any["i", "j"],
        "ranges" => Dict{String, Any}(
            "i" => Any[1, NI], "j" => Any[1, NJ],
            "k" => Any[1, M], "l" => Any[1, M]
        ),
        "expr" => Dict{String, Any}(
            "op" => "*", "args" => Any[
                Dict{String, Any}(
                    "op" => "index", "args" => Any[
                        Dict{String, Any}("op" => "const", "args" => Any[], "value" => W),
                        "i", "j", "k", "l",
                    ]
                ),
                Dict{String, Any}(
                    "op" => "index",
                    "args" => Any["q", donor("i", "k"), donor("j", "l")]
                ),
            ]
        )
    )
    zero_rhs = Dict{String, Any}(
        "op" => "faq", "args" => Any[],
        "output_idx" => Any["a", "b"],
        "ranges" => Dict{String, Any}("a" => Any[1, NQ], "b" => Any[1, NQ]), "expr" => 0.0
    )
    q_lhs = Dict{String, Any}(
        "op" => "faq", "args" => Any[],
        "output_idx" => Any["a", "b"],
        "ranges" => Dict{String, Any}("a" => Any[1, NQ], "b" => Any[1, NQ]),
        "expr" => _de_Dt(_de_ix("q", "a", "b"))
    )
    out_lhs = Dict{String, Any}(
        "op" => "faq", "args" => Any[],
        "output_idx" => Any["i", "j"],
        "ranges" => Dict{String, Any}("i" => Any[1, NI], "j" => Any[1, NJ]),
        "expr" => _de_Dt(_de_ix("out", "i", "j"))
    )
    doc = Dict{String, Any}(
        "esm" => "2.0.0",
        "metadata" => Dict{String, Any}("name" => "de_halo"),
        "models" => Dict{String, Any}(
            "R" => Dict{String, Any}(
                "variables" => Dict{String, Any}(
                    "q" => _de_state(shape = Any["a", "b"]),
                    "out" => _de_state(shape = Any["i", "j"])
                ),
                "equations" => Any[
                    Dict{String, Any}("lhs" => q_lhs, "rhs" => zero_rhs),
                    Dict{String, Any}("lhs" => out_lhs, "rhs" => agg),
                ]
            )
        )
    )
    ics = Dict{String, Any}()
    for i in 1:NI, j in 1:NJ
        ics["R.out[$i,$j]"] = 0.0
    end
    for a in 1:NQ, b in 1:NQ
        ics["R.q[$a,$b]"] = Float64(10a + b)
    end
    return (doc, ics, NI, NJ, M)
end

# The routing this fixture depends on is named rather than inherited: the
# contraction loop tier has to take the reduction (so there ARE per-cell
# `rhs_list` entries to batch) and the whole-array contraction tier must not
# take it first. The loop's floor is lowered to 8 terms here, and the loop
# preempts the affine tier only when the output has fewer cells than the
# contraction has terms, which `_de_halo`'s default `M` is sized for.
_de_halo_build(doc, ics; form = :oop, batch = true, compiler = batch ? :native : :interpreter) =
    withenv(
    "ESS_CONTRACTION_LOOP_MIN" => "8",
    "ESS_ARRAY_CONTRACTION_MIN" => "1024"
) do
    EarthSciAST.Internal.build(
        doc; initial_conditions = ics, form = form,
        compiler
    )
end

function _de_counted_box_doc(n)
    faq(indices, ranges, expr) = Dict{String, Any}(
        "op" => "faq", "args" => Any[], "output_idx" => indices,
        "ranges" => ranges, "expr" => expr
    )
    out = Dict("i" => [1, 4])
    src = Dict("j" => [1, n])
    # Include a ghost read at (i, k) = (1, 1) and at the high end
    # of the other lanes. Every output sees different weights.
    weight = Dict(
        "op" => "const", "args" => Any[], "value" => [
            [Float64(mod(i + 2k, 7) + 1) for k in 1:n] for i in 1:4
        ]
    )
    donor = _de_o("-", _de_o("+", "k", "i"), 2)
    terms = faq(
        ["i"], merge(out, Dict("k" => [1, n])),
        Dict(
            "op" => "*", "args" => Any[
                Dict("op" => "index", "args" => Any[weight, "i", "k"]),
                Dict("op" => "index", "args" => Any["q", donor]),
            ]
        )
    )
    terms["semiring"] = "sum_product"
    return Dict{String, Any}(
        "esm" => "2.0.0", "metadata" => Dict("name" => "CountedBox"),
        "models" => Dict(
            "M" => Dict(
                "variables" => Dict(
                    "q" => _de_state(shape = Any["j"]),
                    "y" => _de_state(shape = Any["i"])
                ),
                "equations" => [
                    Dict(
                        "lhs" => faq(["j"], src, _de_Dt(_de_ix("q", "j"))),
                        "rhs" => faq(["j"], src, 0.0)
                    ),
                    Dict(
                        "lhs" => faq(["i"], out, _de_Dt(_de_ix("y", "i"))),
                        "rhs" => terms
                    ),
                ]
            )
        )
    )
end

@testset "direct StableHLO emission from the compiled IR" begin
    @testset "elementwise_gather conformance fixture" begin
        fixture = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "conformance",
            "elementwise_observed_gather", "fixtures",
            "elementwise_gather.esm"
        )
        golden_path = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "conformance",
            "elementwise_observed_gather", "golden",
            "elementwise_gather.json"
        )
        @test isfile(fixture)
        file = ESM_DE.load_path(fixture)
        fo, u0, p, tspan, vmap = EarthSciAST.Internal.build(file; form = :oop)
        fi!, u0i, _, _, _ = EarthSciAST.Internal.build(file)
        @test u0 == u0i
        n = length(u0)
        samples = [
            (copy(u0), 0.0),
            (collect(1.0:n), 0.37),
            (sin.(1.0:n) .* 3.0, 1.0),
            (fill(-2.5, n), 0.5),
        ]
        _, cd_, compiled = _de_compare("elementwise_gather", fo, fi!, p, samples; census = true, var_map = vmap)

        # The RHS of this fixture is state-independent and u0 = 0 over a unit
        # span, so du at t = 0 IS the golden solution at t = 1.
        ur = RX_DE.ConcreteRArray(copy(u0)); tr = RX_DE.ConcreteRNumber(0.0)
        du_d = Array(compiled(ur, _de_dev(p), tr))
        golden = JSON3.read(read(golden_path, String))
        for a in golden.assertions
            a.reduce === nothing || continue
            idx = a.assertion_idx
            # assertion order in the fixture: u[lev=1], u[lev=3], max, min, s
            slot = idx == 1 ? vmap["Column.u[1]"] : idx == 2 ? vmap["Column.u[3]"] :
                vmap["Column.s"]
            @test abs(du_d[slot] - a.actual) <= 1.0e-11
        end

        # What the IR asked for, and nothing else. The `total` contraction is a
        # literal-only subtree, so the host const-fold takes it at emission and
        # only the fill kernel's ONE lane `cosine` survives; the spike, which had
        # no const-fold, emitted five.
        @test get(cd_, "cosine", 0) == 1
        @test get(cd_, "dynamic_update_slice", 0) == 0
        @test get(cd_, "gather", 0) == 0
        @test get(cd_, "concatenate", 0) >= 1
        # One constant per distinct literal, nothing per USE.
        @test get(cd_, "constant", 0) <= 8
    end

    @testset "reaction–diffusion: state, parameters, pow, boundary kernels" begin
        N = 8
        fo, u0, p, _, _ = EarthSciAST.Internal.build(_de_rd(N); form = :oop)
        fi!, _, _, _, _ = EarthSciAST.Internal.build(_de_rd(N))
        u1 = collect(range(0.2, 1.7; length = N))
        samples = [(u1, 0.0), (u1 .^ 2 .- 0.5, 2.0), (reverse(u1) .* 1.3, 10.0)]
        _, cd_ = _de_compare("reaction_diffusion", fo, fi!, p, samples; census = true)
        @test get(cd_, "dynamic_update_slice", 0) == 0
        @test get(cd_, "gather", 0) == 0
    end

    @testset "live forcing buffers are program INPUTS, refreshed in place" begin
        # The gap that made every ReSEACT-class model refuse. `wind` is bound by
        # reference; under direct emission it must arrive through the ARGUMENT
        # list, so an in-place refresh is seen by the already-compiled program.
        N = 8
        wind = fill(1.0, N)
        pa = Dict("wind" => wind)
        fi!, _, p, _, _ = EarthSciAST.Internal.build(_de_forced(N); param_arrays = pa)
        fo, _, _, _, _ = EarthSciAST.Internal.build(_de_forced(N); form = :oop, param_arrays = pa)
        host = ESM_DE.forcing_buffers(fo)
        @test keys(host) == (:wind,)
        @test host.wind === wind                      # aliased, not copied
        dev = map(RX_DE.ConcreteRArray, host)

        u = _de_seed(N)
        samples = [(u, 0.0), (u .* 2.0 .+ 0.3, 1.5)]
        d, _, xla = _de_compare("forcing_buffers", fo, fi!, p, samples; buffers = dev)
        @test get(d.stats, :forcing_input, 0) >= 1    # read as an input, not baked

        # THE POINT: a host refresh mirrored into the SAME device arrays is seen
        # by the compiled program, with no recompile.
        pr = _de_dev(p)
        ur = RX_DE.ConcreteRArray(copy(u)); tr = RX_DE.ConcreteRNumber(0.0)
        before = _de_ip(fi!, u, p, 0.0)
        @test isapprox(Array(xla(ur, pr, tr, dev)), before; rtol = 1.0e-12)
        wind .= 100.0                                  # the in-place host refresh
        ESM_DE.sync_forcing!(dev, host)                # the post_refresh hook
        fresh = _de_ip(fi!, u, p, 0.0)
        @test maximum(abs, fresh .- before) ≈ 99.0 rtol = 1.0e-12   # it really changed
        @test isapprox(Array(xla(ur, pr, tr, dev)), fresh; rtol = 1.0e-12)

        # And the THREE-argument form refuses this model by name, rather than
        # baking the host buffer in as a constant.
        d3 = EXT_DE.direct_rhs(fo)
        err = nothing
        try
            RX_DE.@compile sync = true d3(ur, pr, tr)
        catch e
            err = e
        end
        de = _de_unwrap(err)
        @test de isa ESM_DE.DirectEmitError
        @test de.code == ESM_DE.E_DIRECT_EMIT_UNSUPPORTED
        @test occursin("wind", de.detail)
        @test occursin("direct_rhs_with_buffers", de.detail)
    end

    @testset "a live forcing read at a contraction loop's counter" begin
        # `D(s) = Σ_{k=1}^{12} F[k]·k`: long enough for the run-time contraction
        # loop, whose term reads the live buffer at the counter (a
        # `_NK_LIVE_GATHER`). Emission unrolls the loop and reads each term
        # from the `buffers` argument, so a refresh is seen.
        n = 12
        doc = _de_doc(
            "LG", Dict{String, Any}(
                "s" => _de_state(default = 0.0),
                "F" => Dict{String, Any}("type" => "parameter", "shape" => Any["k"])
            ),
            Any[
                Dict{String, Any}(
                    "lhs" => _de_Dt("s"),
                    "rhs" => Dict{String, Any}(
                        "op" => "faq", "args" => Any[], "output_idx" => Any[],
                        "ranges" => Dict("k" => Any[1, n]),
                        "expr" => _de_o("*", _de_ix("F", "k"), "k")
                    )
                ),
            ]
        )
        F = collect(1.0:n) ./ 7
        pa = Dict("M.F" => F)
        fi!, _, p, _, _ = EarthSciAST.Internal.build(doc; param_arrays = pa)
        fo, _, _, _, _ = EarthSciAST.Internal.build(doc; form = :oop, param_arrays = pa)
        host = ESM_DE.forcing_buffers(fo)
        dev = map(RX_DE.ConcreteRArray, host)
        db = EXT_DE.direct_rhs_with_buffers(fo)
        pr = _de_dev(p)
        u = [0.3]
        ur = RX_DE.ConcreteRArray(copy(u)); tr = RX_DE.ConcreteRNumber(0.0)
        xla = RX_DE.@compile sync = true db(ur, pr, tr, dev)
        before = _de_ip(fi!, u, p, 0.0)
        @test isapprox(Array(xla(ur, pr, tr, dev)), before; rtol = 1.0e-12)
        F .= reverse(F)
        ESM_DE.sync_forcing!(dev, host)
        fresh = _de_ip(fi!, u, p, 0.0)
        @test fresh != before
        @test isapprox(Array(xla(ur, pr, tr, dev)), fresh; rtol = 1.0e-12)

        # The host can read F[k + m], 0 outside F, at run time. The
        # direct emitter must report that it cannot use the traced subscript.
        shifted = deepcopy(doc)
        mvars = shifted["models"]["M"]["variables"]
        mvars["m"] = _de_state(default = 0.0)
        push!(shifted["models"]["M"]["equations"], Dict{String, Any}("lhs" => _de_Dt("m"), "rhs" => 0.0))
        shifted["models"]["M"]["equations"][1]["rhs"]["expr"] =
            _de_o("*", _de_ix("F", _de_o("+", "k", "m")), "k")
        fi_shift!, u_shift, p_shift, _, map_shift = EarthSciAST.Internal.build(shifted; param_arrays = pa)
        @test _de_ip(fi_shift!, u_shift, p_shift, 0.0)[map_shift["M.s"]] ≈ only(fresh) rtol = 1.0e-12
        outside = copy(u_shift)
        outside[map_shift["M.m"]] = 1.0
        @test _de_ip(fi_shift!, outside, p_shift, 0.0)[map_shift["M.s"]] ≈
            sum(k * F[k + 1] for k in 1:(n - 1)) rtol = 1.0e-12

        fo_shift, _, _, _, _ = EarthSciAST.Internal.build(shifted; form = :oop, param_arrays = pa)
        d_shift = EXT_DE.direct_rhs_with_buffers(fo_shift)
        dev_shift = map(RX_DE.ConcreteRArray, ESM_DE.forcing_buffers(fo_shift))
        ur_shift = RX_DE.ConcreteRArray(copy(u_shift))
        pr_shift = _de_dev(p_shift)
        err = try
            RX_DE.@compile sync = true d_shift(ur_shift, pr_shift, tr, dev_shift)
            nothing
        catch e
            e
        end
        de = _de_unwrap(err)
        @test de isa ESM_DE.DirectEmitError
        @test de.code == ESM_DE.E_DIRECT_EMIT_UNSUPPORTED
        @test occursin("computed subscript", de.construct)
    end

    @testset "the read cost model: slices per run, or one cross-producer gather" begin
        # The DECISION is pure arithmetic and needs no MLIR context.
        # `runs` is the negative control: the pre-2026-09-15 shape, never gathers.
        let o = EXT_DE.DirectEmitOptions(; read = :runs)
            @test !EXT_DE._de_gather_is_cheaper(o, 400, 1104)
            @test !EXT_DE._de_gather_is_cheaper(o, 600, 1000)
        end
        # The DEFAULT is the cost model, with nothing set.
        let o = EXT_DE.DirectEmitOptions()
            @test EXT_DE._de_gather_is_cheaper(o, 400, 1104)
            @test !EXT_DE._de_gather_is_cheaper(o, 6, 216)
        end
        let o = EXT_DE.DirectEmitOptions(; read = :gather)
            # 400 runs over 1,104 positions: average run 2.8, shorter than the
            # break-even 4, so one gather is the cheaper program. The rule this
            # replaced asked `400 > 1104 ÷ 2` and said no.
            @test EXT_DE._de_gather_is_cheaper(o, 400, 1104)
            @test EXT_DE._de_gather_is_cheaper(o, 8, 24)
            # THE PIECE CAP, AND IT IS THE PIECE FLOOR. Average run length is a
            # property of the STENCIL and does not move with the grid; the
            # number of pieces is proportional to cells. A read whose runs are
            # LONGER than the break-even — a column walk over a sixteen-level
            # model, say — therefore keeps failing the average-run test at every
            # grid size while its piece count grows without bound. And a slice
            # costs more than the average-run test can see: its REVERSE is a
            # pad-and-add that becomes more slices, and the passes that
            # deduplicate slices are quadratic in how many there are, while a
            # gather's reverse is one scatter.
            @test EXT_DE._de_gather_is_cheaper(o, 9, 9 * 7)     # avg 7, over the cap
            @test !EXT_DE._de_gather_is_cheaper(o, 8, 8 * 7)    # avg 7, AT the cap
            @test !EXT_DE._de_gather_is_cheaper(o, 1, 216)      # one affine run
            @test !EXT_DE._de_gather_is_cheaper(o, 6, 216)      # avg 36, under the cap
            @test EXT_DE._de_gather_is_cheaper(o, 936, 6552)    # a whole-grid column read
            @test EXT_DE._de_gather_is_cheaper(o, 100, 100_000) # avg 1000, still capped
            # The cap and the floor are ONE number, so the average-run test is
            # consulted at exactly that many pieces and nowhere else.
            @test EXT_DE._de_gather_is_cheaper(o, 8, 24)        # avg 3, at the cap
            @test !EXT_DE._de_gather_is_cheaper(o, 7, 21)       # avg 3, under the floor
        end
        # The cap is overridable, and lifting it leaves the average-run test
        # alone — the negative control for the clause, and the shape the cap of
        # 64 this replaces produced.
        let o = EXT_DE.DirectEmitOptions(; read = :gather, gather_max_pieces = typemax(Int))
            @test !EXT_DE._de_gather_is_cheaper(o, 936, 6552)
            @test !EXT_DE._de_gather_is_cheaper(o, 100, 100_000)
            @test EXT_DE._de_gather_is_cheaper(o, 400, 1104)    # the average-run test
        end
        let o = EXT_DE.DirectEmitOptions(; read = :gather, gather_max_pieces = 64)
            @test EXT_DE._de_gather_is_cheaper(o, 65, 65 * 7)
            @test !EXT_DE._de_gather_is_cheaper(o, 64, 64 * 7)
            @test !EXT_DE._de_gather_is_cheaper(o, 9, 9 * 7)
        end
        let o = EXT_DE.DirectEmitOptions(; read = :gather, gather_max_pieces = 4)
            @test EXT_DE._de_gather_is_cheaper(o, 5, 10_000)
            @test !EXT_DE._de_gather_is_cheaper(o, 4, 10_000)
        end

        # WHETHER THE MAP'S CANONICAL BASE IS WORTH BUILDING is the same line,
        # and it is drawn on the piece count alone: the base costs one
        # concatenate and at most one reordering gather, which is cheap against
        # a read that shatters past the cap and not against one that is a single
        # affine run. `runs` never builds one, so it stays the exact negative
        # control; `always` builds one for anything with more than a single run.
        let o = EXT_DE.DirectEmitOptions(; read = :gather)
            @test EXT_DE._de_canon_worth(o, 9)
            @test !EXT_DE._de_canon_worth(o, 8)
            @test !EXT_DE._de_canon_worth(o, 3)
        end
        let o = EXT_DE.DirectEmitOptions(; read = :gather, gather_max_pieces = 64)
            @test EXT_DE._de_canon_worth(o, 65)
            @test !EXT_DE._de_canon_worth(o, 64)
            @test !EXT_DE._de_canon_worth(o, 8)
        end
        let o = EXT_DE.DirectEmitOptions(; read = :runs)
            @test !EXT_DE._de_canon_worth(o, 10_000)
        end
        let o = EXT_DE.DirectEmitOptions(; read = :always)
            @test EXT_DE._de_canon_worth(o, 2)
            @test !EXT_DE._de_canon_worth(o, 1)
        end
        let o = EXT_DE.DirectEmitOptions(; read = :gather, gather_max_pieces = 2)
            @test EXT_DE._de_canon_worth(o, 3)
            @test !EXT_DE._de_canon_worth(o, 2)
        end
        # `always` is the measurement lever: gather anything with more than one
        # run, and no budget on the base.
        let o = EXT_DE.DirectEmitOptions(; read = :always)
            @test EXT_DE._de_gather_is_cheaper(o, 2, 10_000)
            @test !EXT_DE._de_gather_is_cheaper(o, 1, 216)
            @test EXT_DE._de_gather_base_fits(4, false, 10_000_000, typemax(Int))
        end

        # THE BASE BUDGET, the other half of the decision and the one that
        # decided ReSEACT's transport half. Wanting the gather is not enough:
        # a cross-producer gather also needs the producers concatenated, and
        # that concatenate is what the budget bounds.
        let small = EXT_DE._de_gather_base_max(3744),      # a 288-cell model
                conus = EXT_DE._de_gather_base_max(85_176)     # a continental one
            # THE BUDGET IS RELATIVE TO THE EXTENDED STATE, with the old
            # absolute value as a floor. A small model keeps the headroom it
            # had; a large one gets a budget its own whole state fits inside,
            # which is what an absolute constant could not do.
            @test small == 1 << 16
            @test conus == 4 * 85_176
            @test conus > 1 << 16
            # One producer, no structural zero: `_de_concat` of a single piece
            # IS that piece, so there is no copy to charge and no size at which
            # to decline.
            @test EXT_DE._de_gather_base_fits(1, false, 476_928, small)
            # The shape that matters: ReSEACT's stencil reads 432 positions out
            # of the 3744-slot extended state beside a 2304-slot buffer. The
            # per-read rule this replaced compared 6048 against `max(8*432,
            # 4096)` and declined; the copy is 6048 elements, paid once for all
            # 240 reads that share the producer set.
            @test EXT_DE._de_gather_base_fits(2, false, 3744 + 2304, small)
            # A base whose copy is larger than the budget still declines.
            @test !EXT_DE._de_gather_base_fits(2, false, (1 << 16) + 1, small)
            @test EXT_DE._de_gather_base_fits(2, false, 1 << 16, small)
            # And a structural zero makes even a single producer a concatenate.
            @test !EXT_DE._de_gather_base_fits(1, true, 476_928, small)
            # THE CLAUSE THAT REFUSED EVERY CROSS-PRODUCER READ AT SCALE. A
            # continental extended state is 85,176 slots, larger than the
            # absolute 65,536 this replaces, so a base spanning it — the output
            # assembly's, which spans every producer there is — was declined by
            # construction at every grid past that size. On the model's own
            # budget it is not.
            @test !EXT_DE._de_gather_base_fits(2, false, 85_176, 1 << 16)
            @test EXT_DE._de_gather_base_fits(2, false, 85_176, conus)
            @test EXT_DE._de_gather_base_fits(40, true, 85_176 + 1, conus)
        end
        # The override reproduces the per-read rule's effect on this model, and
        # is how the negative control in reseact.esm's COMPILE_COST.md was run.
        let
            @test !EXT_DE._de_gather_base_fits(2, false, 3744 + 2304, 4096)
            @test EXT_DE._de_gather_base_fits(1, false, 476_928, 4096)
        end

        # And the two read forms are the SAME PROGRAM numerically. A 3-axis
        # stencil over 343 cells is the shape that shatters: its reads span two
        # producers and run two to four positions at a time. (Spelled per cell,
        # so the cross product of its three derivatives' regions stays one
        # stencil rather than three lifted observeds.)
        fix = fullrank_per_cell_fixture()
        @test isfile(fix)
        flat = ESM_DE.flatten(ESM_DE.load_path(fix))
        fo, u0, p, _, _ = EarthSciAST.Internal.build(flat; form = :oop)
        fi!, _, _, _, _ = EarthSciAST.Internal.build(flat)
        n = length(u0)
        u1 = Float64[sin(0.1 * i) + 1.5 for i in 1:n]
        ref = _de_ip(fi!, u1, p, 0.4)
        pr = _de_dev(p)
        ur = RX_DE.ConcreteRArray(copy(u1)); tr = RX_DE.ConcreteRNumber(0.4)
        tallies = Dict{String, Dict{Symbol, Int}}()
        outs = Dict{String, Vector{Float64}}()
        # Reuse the default gather executable for the full-rank template-call
        # probes. The other read modes still compile and run independently.
        d = EXT_DE.direct_rhs(fo; options = EXT_DE.DirectEmitOptions())
        xla = RX_DE.@compile sync = true d(ur, pr, tr)
        outs["gather"] = Array(xla(ur, pr, tr))
        @test isapprox(outs["gather"], ref; rtol = 1.0e-12, atol = 0.0)
        tallies["gather"] = copy(d.stats)
        @testset "template calls (full-rank transport fixture)" begin
            u2 = Float64[0.5 + 0.01 * i + cos(0.3 * i)^2 for i in 1:n]
            for (u, t) in ((u1, 0.0), (u2, 0.75))
                got = Array(xla(RX_DE.ConcreteRArray(copy(u)), pr, RX_DE.ConcreteRNumber(t)))
                @test isapprox(got, _de_ip(fi!, u, p, t); rtol = 1.0e-12, atol = 0.0)
            end
        end
        for mode in ("runs", "always")
            let o = EXT_DE.DirectEmitOptions(; read = Symbol(mode))
                d = EXT_DE.direct_rhs(fo; options = o)
                xla = RX_DE.@compile sync = true d(ur, pr, tr)
                outs[mode] = Array(xla(ur, pr, tr))
                @test isapprox(outs[mode], ref; rtol = 1.0e-12, atol = 0.0)
                tallies[mode] = copy(d.stats)
            end
        end
        # And the budget is a SHAPE decision, not a numerical one: the same
        # model emitted with the per-read budget the default replaces has to
        # agree to the last bit.
        let o = EXT_DE.DirectEmitOptions(; gather_base_max = 64)
            d = EXT_DE.direct_rhs(fo; options = o)
            xla = RX_DE.@compile sync = true d(ur, pr, tr)
            @test isapprox(Array(xla(ur, pr, tr)), ref; rtol = 1.0e-12, atol = 0.0)
            tallies["base64"] = copy(d.stats)
        end
        # AND THE PIECE CAP, emitted rather than asserted in arithmetic. The
        # fixture's reads decompose into two or three pieces, under both the
        # shipped cap and the piece floor, so this fixture does not reach the
        # cap and `cap64` — the PREVIOUS EMISSION FORM, the cap this replaces —
        # has to emit it identically. The cap is then exercised by setting it
        # BELOW the fixture's reads: every read past it becomes one gather, and
        # the numbers do not move.
        for (nm, cap) in (("cap64", "64"), ("cap2", "2"))
            let o = EXT_DE.DirectEmitOptions(; read = :gather, gather_max_pieces = parse(Int, cap))
                d = EXT_DE.direct_rhs(fo; options = o)
                xla = RX_DE.@compile sync = true d(ur, pr, tr)
                outs[nm] = Array(xla(ur, pr, tr))
                @test isapprox(outs[nm], ref; rtol = 1.0e-12, atol = 0.0)
                tallies[nm] = copy(d.stats)
            end
        end
        for (k, v) in sort!(collect(tallies); by = first)
            println("  read-form tally ", rpad(k, 7), " ", v)
        end
        # The point of the mode: fewer slices, and the gathers that replace them.
        @test get(tallies["gather"], :slice, 0) < get(tallies["runs"], :slice, 0)
        @test get(tallies["gather"], :gather, 0) > get(tallies["runs"], :gather, 0)
        # THE BUDGET, ON THIS FIXTURE, IS THE OUTPUT ASSEMBLY'S. None of the
        # fixture's DESCRIPTOR reads can exercise it — every one of them lies in
        # ONE producer (a single-tracer model with no second buffer), and a
        # one-producer base is not a concatenate at all, so there is no copy to
        # charge. The ASSEMBLY of `du` is the cross-producer read in this
        # program: it reads every kernel result value at once, so its base IS a
        # concatenate and a 64-element budget declines it. That is the whole
        # visible difference — the assembly falls back to slices per run, the
        # descriptor reads are emitted identically, and the numbers agree to the
        # last bit either way (the `isapprox` above).
        for k in (
                :kernels, :arith, :broadcast_in_dim,
                Symbol("sliceN@kernel.runs"), Symbol("gather@kernel.x"),
                Symbol("concat@kernel.x"),
            )
            @test get(tallies["base64"], k, 0) == get(tallies["gather"], k, 0)
        end
        # THE OUTPUT ASSEMBLY EMITS NOTHING once the map has a canonical base.
        # The assembly reads slots 1..n of `du`, and the canonical base IS the
        # map in slot order, so the read is the base: no slice, no gather, no
        # index constant, and the one concatenate is charged to the base rather
        # than to the assembly. Refusing the base (the 64-element budget) is
        # what puts the assembly back on a slice per run: the ASSEMBLY's base
        # spans every producer there is and a 64-element copy does not hold it,
        # so that arm builds strictly fewer canonical bases and emits the
        # assembly as slices.
        for k in (
                Symbol("slice1@assemble.runs"), Symbol("sliceN@assemble.runs"),
                Symbol("gather@assemble.x"), Symbol("concat@assemble.x"),
            )
            @test get(tallies["gather"], k, 0) == 0
        end
        @test get(tallies["gather"], :canon_base, 0) >= 1
        @test get(tallies["base64"], :canon_base, 0) <
            get(tallies["gather"], :canon_base, 0)
        @test get(tallies["base64"], Symbol("gather@assemble.x"), 0) == 0
        @test get(tallies["base64"], Symbol("slice1@assemble.runs"), 0) > 0
        # THE PIECE CAP: past it a read is one gather however its runs look. The
        # fixture sits under the shipped cap, so the cap this replaces emits it
        # op for op; dropping the cap below the fixture's reads trades its
        # slices for gathers; and all three are the same program numerically.
        @test get(tallies["gather"], :slice, 0) == get(tallies["cap64"], :slice, 0)
        @test get(tallies["gather"], :gather, 0) == get(tallies["cap64"], :gather, 0)
        @test get(tallies["cap2"], :slice, 0) < get(tallies["gather"], :slice, 0)
        @test get(tallies["cap2"], :gather, 0) > get(tallies["gather"], :gather, 0)
        @test isapprox(outs["gather"], outs["cap64"]; rtol = 1.0e-12, atol = 0.0)
        @test isapprox(outs["gather"], outs["cap2"]; rtol = 1.0e-12, atol = 0.0)
        @test isapprox(outs["gather"], outs["runs"]; rtol = 1.0e-12, atol = 0.0)
        # `always` gathers everything with more than one run, so it is the floor
        # on slices and the ceiling on gathers.
        @test get(tallies["always"], :slice, 0) <= get(tallies["gather"], :slice, 0)
        @test get(tallies["always"], :gather, 0) >= get(tallies["gather"], :gather, 0)
    end

    @testset "the gather's index vector: one constant per distinct vector" begin
        # WHAT A GATHER COSTS BESIDES ITS OPERATION is the index vector, and
        # that is data rather than ops: it does not show up in an op census and
        # it is what a module of gathers ships. The index vector is a property
        # of the READ ALONE — the slot map is written between reads, and a write
        # retires the canonical base those reads address, so the same slots come
        # back as a different gather over a different value at exactly the same
        # indices — so it is interned on its CONTENTS, separately from the
        # gather, and a module carries one copy of each distinct one.
        fix = joinpath(
            TESTUTILS_REPO_ROOT, "tests", "bench",
            "transport_3axis_7cubed_fullrank.esm"
        )
        @test isfile(fix)
        flat = ESM_DE.flatten(ESM_DE.load_path(fix))
        fo, u0, p, _, _ = EarthSciAST.Internal.build(flat; form = :oop)
        fi!, _, _, _, _ = EarthSciAST.Internal.build(flat)
        n = length(u0)
        u1 = Float64[sin(0.1 * i) + 1.5 for i in 1:n]
        ref = _de_ip(fi!, u1, p, 0.4)
        pr = _de_dev(p)
        ur = RX_DE.ConcreteRArray(copy(u1)); tr = RX_DE.ConcreteRNumber(0.4)

        # `always` is the shape that spends index data: every read with more
        # than one run becomes a gather, so the module is all index vector.
        mods = Dict{String, String}()
        tallies = Dict{String, Dict{Symbol, Int}}()
        for bits in ("32", "64")
            let o = EXT_DE.DirectEmitOptions(; read = :always, gather_index_bits = parse(Int, bits))
                d = EXT_DE.direct_rhs(fo; options = o)
                mods[bits] = repr(RX_DE.@code_hlo optimize = false d(ur, pr, tr))
                tallies[bits] = copy(d.stats)
                xla = RX_DE.@compile sync = true d(ur, pr, tr)
                @test isapprox(Array(xla(ur, pr, tr)), ref; rtol = 1.0e-12, atol = 0.0)
            end
        end
        idx32 = _de_index_constants(mods["32"])
        idx64 = _de_index_constants(mods["64"])
        println(
            "  index vectors: ", length(idx32), " constants, ",
            length(Set(idx32)), " distinct; tally ",
            get(tallies["32"], :gather_index, 0), " of ",
            get(tallies["32"], :gather, 0), " gathers"
        )
        @test !isempty(idx32)
        # ONE CONSTANT PER DISTINCT VECTOR, which is the whole of the lever:
        # no two index constants in the module carry the same contents, and
        # the emitter's own count of them is the module's.
        @test length(Set(idx32)) == length(idx32)
        @test length(idx32) == get(tallies["32"], :gather_index, 0)
        @test get(tallies["32"], :gather_index, 0) <=
            get(tallies["32"], :gather, 0)
        # And the gather itself is interned the way the slice and concatenate
        # forms are, so a read that recurs over the same value costs one.
        @test get(tallies["32"], :gather, 0) >= 1

        # THE ELEMENT TYPE IS NOT A SHAPE DECISION. Narrowing the index halves
        # the data and changes nothing else: the same gathers, the same index
        # vectors, the same numbers.
        @test tallies["32"] == tallies["64"]
        # The vectors themselves are printed in the element type's own spelling,
        # so it is their COUNT and their distinctness that carry across.
        @test length(idx64) == length(idx32)
        @test length(Set(idx64)) == length(idx64)
        @test occursin("x1xi32>", mods["32"])
        @test !occursin("x1xi64>", mods["32"])
        @test occursin("x1xi64>", mods["64"])
        @test !occursin("x1xi32>", mods["64"])
    end

    @testset "the gather's index width" begin
        # THE DECISION is pure arithmetic and needs no MLIR context.
        @test EXT_DE.DirectEmitOptions().gather_index_bits == 32
        envopts(v) = EXT_DE.DirectEmitOptions(Dict("ESM_DIRECT_GATHER_INDEX_BITS" => v))
        @test envopts("64").gather_index_bits == 64
        @test envopts("32").gather_index_bits == 32
        # A width the gather has no form for is a refusal, not a fallback, and
        # it is refused when the options are built, before any emission.
        @test_throws ESM_DE.DirectEmitError envopts("16")
        @test_throws ESM_DE.DirectEmitError envopts("wide")
        @test_throws ESM_DE.DirectEmitError EXT_DE.DirectEmitOptions(; gather_index_bits = 16)
        # So is a read mode that names nothing.
        @test_throws ESM_DE.DirectEmitError EXT_DE.DirectEmitOptions(
            Dict("ESM_DIRECT_EMIT_READ" => "gahter")
        )
        # The template-call placement reads its own variable, refused the same way.
        @test EXT_DE.DirectEmitOptions(Dict{String, String}()).calls === :functions
        @test EXT_DE.DirectEmitOptions(Dict("ESM_DIRECT_EMIT_CALLS" => "inline")).calls === :inline
        @test_throws ESM_DE.DirectEmitError EXT_DE.DirectEmitOptions(
            Dict("ESM_DIRECT_EMIT_CALLS" => "sometimes")
        )
        # THE ONE THING THAT FORCES THE WIDE FORM is a base a 32-bit index
        # cannot address. Nothing a slot map that fits in memory reaches — the
        # boundary is pinned here because no fixture can reach it.
        @test EXT_DE._de_index_bits(6_552, 32) == 32
        @test EXT_DE._de_index_bits(85_176, 32) == 32
        @test EXT_DE._de_index_bits(Int(typemax(Int32)), 32) == 32
        @test EXT_DE._de_index_bits(Int(typemax(Int32)) + 1, 32) == 64
        # And the override is honoured at every length.
        @test EXT_DE._de_index_bits(6_552, 64) == 64
        @test EXT_DE._de_index_bits(Int(typemax(Int32)) + 1, 64) == 64
    end

    @testset "the lane-batched scalar surface: one whole-lane read per group" begin
        doc, ics, NI, NJ, M = _de_halo()
        fo, u0, p, _, vmap = _de_halo_build(doc, ics)
        fi!, u0i, _, _, _ = _de_halo_build(doc, ics; form = :inplace)
        @test u0 == u0i

        # WITNESS, on the BUILD: the surface really is one group of NI*NJ
        # congruent lanes with nothing left on the per-entry path. A silent
        # decline back to singles would make every assertion below vacuous.
        rhsf = getfield(fo, :rhs)
        rb = getfield(rhsf, :rhs_batches)
        @test length(rb.groups) == 1
        @test rb.n_batched == NI * NJ
        @test isempty(rb.rest)

        n = length(u0)
        samples = [
            (copy(u0), 0.0),
            (Float64[u0[k] + 0.25sin(0.3k) for k in 1:n], 1.0),
            (Float64[u0[k] * (1 + 0.1cos(0.7k)) for k in 1:n], -2.0),
        ]
        d, _ = _de_compare("halo (lane-batched)", fo, fi!, p, samples)

        # The GROUP was emitted as a group, once.
        @test get(d.stats, :scalar_batch, 0) == 1

        # And against the SAME build with the grouping disabled — the
        # unbatched emitter, entry by entry — which is the only comparison that
        # says what the batched surface changes. Same numbers, and a program
        # whose size does not follow the cell count.
        fn, u0n, pn, _, _ = _de_halo_build(doc, ics; batch = false)
        @test isempty(getfield(getfield(fn, :rhs), :rhs_batches).groups)
        dn, _ = _de_compare(
            "halo (per-entry, compiler=:interpreter)", fn, fi!, pn,
            samples; census = false
        )
        println("  batched tally:   ", d.stats)
        println("  per-entry tally: ", dn.stats)
        @test get(dn.stats, :scalar_batch, 0) == 0

        # ONE WHOLE-LANE READ PER TENT POSITION, and not one per cell. The
        # per-entry walk reads the state one element at a time — through a
        # state-gather node (`slice1@rhs_scalar.stategather`) where the build
        # formed one, or a plain state node (`slice1@rhs_scalar.state`) under
        # `compiler=:interpreter`, which forms none; the batched surface reads
        # all `NI*NJ` lanes at once, so the site tally carries NO single-position
        # read at all and exactly `M*M` whole-lane reads — one per position of
        # the tent, whatever form the cost model gives each one.
        reads1(stats) = get(stats, Symbol("slice1@rhs_scalar.stategather"), 0) +
            get(stats, Symbol("slice1@rhs_scalar.state"), 0)
        @test reads1(dn.stats) > 0
        @test reads1(d.stats) == 0
        @test get(d.stats, Symbol("concat@rhs_scalar.x"), 0) +
            get(d.stats, Symbol("gather@rhs_scalar.x"), 0) == M * M

        # WHY THAT IS NOT SPELLED "one gather". This fixture's whole-lane read
        # is AFFINE — lane `(i,j)` reads donor slot `(i+k-1, j+l-1)`, so the
        # lanes land on the state in arithmetic order and the read decomposes
        # into a handful of long runs. The cost model then correctly prefers
        # strided slices to a gather with its O(L) index constant, which is the
        # decision `_de_gather_is_cheaper` exists to make. Force the other side
        # of it and the whole-lane read IS one gather per tent position, with
        # the same numbers.
        let o = EXT_DE.DirectEmitOptions(; read = :always)
            da, _ = _de_compare(
                "halo (lane-batched, gather)", fo, fi!, p,
                samples; census = false, options = o
            )
            println("  batched tally (always): ", da.stats)
            @test get(da.stats, Symbol("gather@rhs_scalar.x"), 0) == M * M
            @test reads1(da.stats) == 0
        end

        # And the emitted program stops following the cell count: the group's
        # arithmetic is emitted ONCE over the lane axis rather than once per
        # cell.
        @test get(d.stats, :arith, 0) * 4 < get(dn.stats, :arith, 0)
        @test get(d.stats, :slice, 0) < get(dn.stats, :slice, 0)
    end

    @testset "a long counted fold emits one rectangular term body" begin
        operation_counts = Int[]
        for n in (48, 96)
            doc = _de_counted_box_doc(n)
            ics = Dict{String, Any}(
                ["M.q[$j]" => sin(j) for j in 1:n]...,
                ["M.y[$i]" => 0.0 for i in 1:4]...
            )
            fo, u0, p, _, _ = _de_halo_build(doc, ics)
            fi!, u0i, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
            @test u0 == u0i
            d, _ = _de_compare("counted box, n = $n", fo, fi!, p, [(u0, 0.0)])
            @test get(d.stats, :counted_reduce_box, 0) == 1
            @test get(d.stats, :reduce, 0) == 1
            @test get(d.stats, Symbol("gather@rhs_scalar.x"), 0) == 1
            push!(operation_counts, get(d.stats, :arith, 0))
        end
        @test operation_counts[1] > 0
        @test operation_counts[1] == operation_counts[2]
    end

    @testset "host-guarded table reads keep state reads batched" begin
        faq(idx, ranges, expr) = Dict(
            "op" => "faq", "args" => Any[], "output_idx" => [idx],
            "ranges" => ranges, "expr" => expr
        )
        n = 32
        slices = Int[]
        for lanes in (8, 16)
            # Lanes choose different branches at the same k, and the table
            # has no entry for the final k (inactive in every lane).
            weights = Dict("op" => "const", "args" => Any[], "value" => Float64.(1:(n - 1)))
            weight = _de_o("ifelse", _de_o("<=", "k", _de_o("+", 8, "i")), _de_ix(weights, "k"), 0)
            donor = _de_o("+", _de_o("*", _de_o("-", "i", 1), n), "k")
            src = Dict("j" => [1, n * lanes])
            out = Dict("i" => [1, lanes])
            rhs = faq("i", merge(out, Dict("k" => [1, n])), _de_o("*", _de_ix("q", donor), weight))
            rhs["semiring"] = "sum_product"
            doc = _de_doc(
                "GuardedBatch", Dict("q" => _de_state(shape = ["j"]), "y" => _de_state(shape = ["i"])),
                [
                    Dict("lhs" => faq("j", src, _de_Dt(_de_ix("q", "j"))), "rhs" => faq("j", src, 0)),
                    Dict("lhs" => faq("i", out, _de_Dt(_de_ix("y", "i"))), "rhs" => rhs),
                ]
            )
            ics = Dict("M.q[$j]" => Float64(j) for j in 1:(n * lanes))
            fo, u0, p, _, _ = _de_halo_build(doc, ics)
            fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
            @test fo.rhs.rhs_batches.n_batched == lanes
            # The term box, then the ordinary lane walk.
            for reduce_min in (n, n + 1)
                options = EXT_DE.DirectEmitOptions(; reduce_min)
                d, _ = _de_compare(
                    "guarded table, lanes = $lanes, reduce_min = $reduce_min", fo, fi!, p, [(u0, 0.0)];
                    census = false, options
                )
                @test get(d.stats, :scalar_batch, 0) == 1
                @test get(d.stats, :counted_reduce_box, 0) == (reduce_min == n ? 1 : 0)
                reduce_min == n || push!(slices, get(d.stats, :slice, 0))
            end
        end
        @test slices[1] == slices[2]
    end

    @testset "host guards skip inactive state-gather subscripts" begin
        faq(idx, ranges, expr) = Dict(
            "op" => "faq", "args" => Any[], "output_idx" => [idx],
            "ranges" => ranges, "expr" => expr
        )
        n, lanes = 32, 8
        enabled = Dict("op" => "const", "args" => Any[], "value" => [isodd(k) ? 1 : 0 for k in 1:16])
        donor = Dict("op" => "const", "args" => Any[], "value" => collect(16:-1:1))
        # Lane i has 17 - i donors. At k = 16 lane 1 reads its last donor, and
        # every other lane's lookup is past the table and discarded.
        flag = _de_o("ifelse", _de_o("<=", "k", _de_o("-", 17, "i")), _de_ix(enabled, "k"), 0)
        subscript = _de_o(
            "+", _de_o("*", _de_o("-", "i", 1), 16), _de_ix(donor, _de_o("+", "k", _de_o("-", "i", 1)))
        )
        term = _de_o("ifelse", _de_o(">", flag, 0), _de_ix("q", subscript), 0)
        src = Dict("j" => [1, 16 * lanes])
        out = Dict("i" => [1, lanes])
        rhs = faq("i", merge(out, Dict("k" => [1, n])), term)
        rhs["semiring"] = "sum_product"
        doc = _de_doc(
            "GuardedStateGather", Dict("q" => _de_state(shape = ["j"]), "y" => _de_state(shape = ["i"])),
            [
                Dict("lhs" => faq("j", src, _de_Dt(_de_ix("q", "j"))), "rhs" => faq("j", src, 0)),
                Dict("lhs" => faq("i", out, _de_Dt(_de_ix("y", "i"))), "rhs" => rhs),
            ]
        )
        ics = Dict("M.q[$j]" => Float64(j) for j in 1:(16 * lanes))
        fo, u0, p, _, _ = _de_halo_build(doc, ics)
        fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
        @test fo.rhs.rhs_batches.n_batched == lanes
        for reduce_min in (n, n + 1)
            options = EXT_DE.DirectEmitOptions(; reduce_min)
            d, _ = _de_compare(
                "guarded state gather, reduce_min = $reduce_min", fo, fi!, p, [(u0, 0.0)];
                census = false, options
            )
            @test get(d.stats, :scalar_batch, 0) == 1
            @test get(d.stats, :counted_reduce_box, 0) == (reduce_min == n ? 1 : 0)
            # The box reads discarded entries as zeros off the state's one
            # shared base, beside the base the output assembly builds. It does
            # not plan a read over each producer.
            @test get(d.stats, :canon_base, 0) == (reduce_min == n ? 2 : 1)
        end
    end

    @testset "individual scalar contractions emit one term body each" begin
        operation_counts = Int[]
        compiler = ESM_DE._plan_with(ESM_DE._plan(:native); oop_merge = false)
        for n in (48, 96)
            doc = _de_counted_box_doc(n)
            ics = Dict{String, Any}(
                ["M.q[$j]" => sin(j) for j in 1:n]...,
                ["M.y[$i]" => 0.0 for i in 1:4]...
            )
            fo, u0, p, _, _ = _de_halo_build(doc, ics; compiler)
            fi!, u0i, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
            @test u0 == u0i
            @test isempty(fo.rhs.rhs_batches.groups)
            options = EXT_DE.DirectEmitOptions(; read = :always)
            d, _ = _de_compare("scalar contraction, n = $n", fo, fi!, p, [(u0, 0.0)]; options)
            @test get(d.stats, :counted_reduce_box, 0) == 4
            @test get(d.stats, :reduce, 0) == 4
            push!(operation_counts, get(d.stats, :arith, 0))
        end
        @test operation_counts[1] > 0
        @test operation_counts[1] == operation_counts[2]
    end

    @testset "scalar batches emit one computed constant gather" begin
        function lookup_doc(n, row)
            sub = _de_o("ifelse", _de_o(">", _de_ix("x", "i"), 0.5), 1, row)
            table = merge(_de_param([[2.0, 11.0], [7.0, 13.0]]), Dict("shape" => ["row", "col"]))
            eq = Dict("lhs" => _de_ao(_de_Dt(_de_ix("x", "i"))), "rhs" => _de_ao(_de_ix("table", sub, 1)))
            return _de_doc(
                "BatchedLookup", Dict("x" => _de_state(shape = ["n"]), "table" => table), [eq];
                index_sets = merge(
                    _de_nset(n), Dict(
                        axis => Dict("kind" => "interval", "size" => 2) for axis in ("row", "col")
                    )
                )
            )
        end
        compiler = ESM_DE._plan_with(ESM_DE._plan(:native); stencil = false)
        operation_counts = Tuple{Int, Int}[]
        for n in (8, 16)
            doc = lookup_doc(n, 2)
            ics = Dict("M.x[$i]" => Float64(isodd(i)) for i in 1:n)
            fo, u0, p, _, _ = _de_halo_build(doc, ics; compiler)
            fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
            @test fo.rhs.rhs_batches.n_batched == n
            d, cd_, _ = _de_compare("batched lookup, n = $n", fo, fi!, p, [(u0, 0.0)]; census = true)
            @test get(d.stats, :const_gather_computed, 0) == 1
            push!(operation_counts, (get(cd_, "gather", 0), get(cd_, "slice", 0)))
        end
        @test operation_counts == [(1, 0), (1, 0)]

        # Row 3 is invalid even though its linear offset is inside the table.
        fo, u0, p, _, _ = _de_halo_build(lookup_doc(8, 3), Dict{String, Any}(); compiler)
        d = EXT_DE.direct_rhs(fo)
        ur, pr, tr = RX_DE.ConcreteRArray(u0), _de_dev(p), RX_DE.ConcreteRNumber(0.0)
        err = try
            RX_DE.@compile d(ur, pr, tr)
            nothing
        catch e
            _de_unwrap(e)
        end
        @test err isa ESM_DE.DirectEmitError
        @test occursin("subscript on dimension 1", err.detail)
    end

    @testset "scalar batches partition computed gathers by table" begin
        compiler = ESM_DE._plan_with(ESM_DE._plan(:native); stencil = false)
        operation_counts = Tuple{Int, Int}[]
        for n in (8, 16)
            vars = Dict{String, Any}()
            eqs = Dict{String, Any}[]
            for (state, table, values) in (("x", "a", [2.0, 7.0]), ("y", "b", [11.0, 13.0]))
                vars[state] = _de_state(shape = ["n"])
                vars[table] = merge(_de_param(values), Dict("shape" => ["entry"]))
                cell = _de_ix(state, "i")
                sub = _de_o("ifelse", _de_o(">", cell, 0.5), 1, 2)
                push!(eqs, Dict("lhs" => _de_ao(_de_Dt(cell)), "rhs" => _de_ao(_de_ix(table, sub))))
            end
            sets = merge(_de_nset(n), Dict("entry" => Dict("kind" => "interval", "size" => 2)))
            doc = _de_doc("TwoLookupTables", vars, eqs; index_sets = sets)
            ics = Dict("M.x[$i]" => Float64(isodd(i)) for i in 1:n)
            merge!(ics, Dict("M.y[$i]" => Float64(iseven(i)) for i in 1:n))
            fo, u0, p, _, _ = _de_halo_build(doc, ics; compiler)
            fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
            @test length(only(fo.rhs.rhs_batches.groups).slots) == 2n
            d, counts, _ = _de_compare("two lookup tables, n = $n", fo, fi!, p, [(u0, 0.0)]; census = true)
            @test get(d.stats, :const_gather_computed, 0) == 2
            push!(operation_counts, (get(counts, "gather", 0), get(counts, "slice", 0)))
        end
        @test operation_counts[1] == operation_counts[2]
        @test operation_counts[1][2] <= 2  # at most one state slice per table
    end

    @testset "scalar batches partition shared tables by selector shape" begin
        compiler = ESM_DE._plan_with(ESM_DE._plan(:native); stencil = false)
        for n in (8, 16)
            vars = Dict{String, Any}(
                "a" => merge(_de_param([2.0, 7.0, 17.0]), Dict("shape" => ["entry"])),
                "b" => merge(_de_param([11.0, 13.0, 19.0]), Dict("shape" => ["entry"]))
            )
            eqs = Dict{String, Any}[]
            for (state, table) in (("x", "a"), ("y", "b"), ("z", "a"))
                vars[state] = _de_state(shape = ["n"])
                cell = _de_ix(state, "i")
                lower_bin = state == "z" ? _de_o("ifelse", _de_o(">", cell, 0.5), 2, 3) : 2
                sub = _de_o("ifelse", _de_o(">", cell, 1.5), 1, lower_bin)
                push!(eqs, Dict("lhs" => _de_ao(_de_Dt(cell)), "rhs" => _de_ao(_de_ix(table, sub))))
            end
            sets = merge(_de_nset(n), Dict("entry" => Dict("kind" => "interval", "size" => 3)))
            doc = _de_doc("MixedLookupSelectors", vars, eqs; index_sets = sets)
            ics = Dict("M.$state[$i]" => Float64(mod(i, 3)) for state in ("x", "y", "z") for i in 1:n)
            fo, u0, p, _, _ = _de_halo_build(doc, ics; compiler)
            fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
            @test length(only(fo.rhs.rhs_batches.groups).slots) == 3n
            d, counts, _ = _de_compare("mixed lookup selectors, n = $n", fo, fi!, p, [(u0, 0.0)]; census = true)
            @test get(d.stats, :const_gather_computed, 0) == 3
            @test get(counts, "slice", 0) <= 3  # at most one state slice per selector group
        end
    end

    @testset "batched counts share one knot lookup per axis" begin
        cst(v) = Dict("op" => "const", "args" => Any[], "value" => v)
        # The equation `D(x) = rhs(i, x)` in each of `queries` cells. As scalar
        # equations their counts stay counted loops, one per lane; in one arrayed
        # equation the build unrolls them.
        function build_counts(rhs, queries, n, looped)
            # Padded, so the states lie in lane order.
            names = ["x$(lpad(i, 2, '0'))" for i in 1:queries]
            vars = looped ? Dict{String, Any}(name => _de_state() for name in names) :
                Dict{String, Any}("x" => _de_state(shape = ["n"]))
            eqs = looped ? [Dict("lhs" => _de_Dt(name), "rhs" => rhs(i, name)) for (i, name) in enumerate(names)] :
                [Dict("lhs" => _de_ao(_de_Dt(_de_ix("x", "i"))), "rhs" => _de_ao(rhs("i", _de_ix("x", "i"))))]
            doc = _de_doc("BatchedCounts", vars, eqs; index_sets = _de_nset(queries))
            ics = Dict((looped ? "M.$(names[i])" : "M.x[$i]") => (n / 2 + i - 4.5) for i in 1:queries)
            compiler = ESM_DE._plan_with(ESM_DE._plan(:native); stencil = false)
            fo, u0, p, _, _ = _de_halo_build(doc, ics; compiler)
            fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
            @test fo.rhs.rhs_batches.n_batched == queries
            has_loop(b) = b.kind === ESM_DE._NK_CONTRACTION_LOOP || any(has_loop, b.children) ||
                any(nd -> any(ch -> occursin("cl(", ESM_DE._oop_batch_sig(ch)), nd.children), b.nodes)
            @test has_loop(only(fo.rhs.rhs_batches.groups).root) == looped
            return fo, u0, p, fi!
        end
        count_below(knot, x, ranges) = Dict(
            "op" => "faq", "args" => Any[], "output_idx" => Any[], "ranges" => ranges,
            "semiring" => "sum_product", "expr" => _de_o("ifelse", _de_o("<", knot, x), 1, 0)
        )

        @testset "selectors, looped = $looped, axes = $naxes" for looped in (true, false), naxes in (1, 2)
            ops = Dict{String, Int}[]
            for (n, queries) in ((64, 8), (128, 8), (128, 16))
                # Lanes alternate between `naxes` shifted uniform axes of one table.
                shift = cst([i % naxes for i in 1:queries])
                knots, table = cst(collect(1.0:(n + 1))), cst(collect(0.0:n))
                fo, u0, p, fi! = build_counts(queries, n, looped) do i, x
                    knot = _de_ix(knots, _de_o("+", "k", _de_ix(shift, i)))
                    _de_ix(table, _de_o("+", 1, count_below(knot, x, Dict("k" => [1, n]))))
                end
                d, counts, _ = _de_compare(
                    "batched knot count, looped = $looped, axes = $naxes, n = $n, queries = $queries",
                    fo, fi!, p, [(u0, 0.0)]; census = true
                )
                @test get(d.stats, :count_fold, 0) == naxes
                looped && @test get(d.stats, :count_plan_steps, 0) == queries + naxes * n
                push!(ops, counts)
            end
            # The affine lookup: the same operations however many knots or lanes.
            @test get(ops[1], "compare", 0) > 0
            @test ops[1] == ops[2] == ops[3]
        end

        # Each lane owns its counter of the loop around the count too.
        @testset "an enclosing loop picks the axis" begin
            n, queries = 64, 16
            knots = cst(collect(1.0:(n + 1)))
            fo, u0, p, fi! = build_counts(queries, n, true) do _, x
                count_below(_de_ix(knots, _de_o("+", "k", "m")), x, Dict("k" => [1, n], "m" => [0, 1]))
            end
            d, _ = _de_compare("nested count", fo, fi!, p, [(u0, 0.0)]; census = false)
            @test get(d.stats, :count_fold, 0) == 2
            @test get(d.stats, :count_plan_steps, 0) == 2 * (queries + n)
        end
    end

    @testset "an axis key names inner counters by depth, enclosing ones by value" begin
        node = ESM_DE._mknode
        # A key counted over `k`: the sum over `j` of `j * k`, `k * k`, or `m * k` with
        # `m` an enclosing loop's counter.
        value(r) = r[]
        function key(pick; inner = 3, enclosing = 3)
            k, j, m = Ref(1), Ref(inner), Ref(enclosing)
            read(r) = node(kind = ESM_DE._NK_LOOPVAR, payload = r)
            factor = (inner = j, counted = k, enclosing = m)[pick]
            body = node(kind = ESM_DE._NK_OP, op = :*, children = [read(factor), read(k)])
            loop = node(
                kind = ESM_DE._NK_CONTRACTION_LOOP, op = :+, payload = ESM_DE._ContractLoop(j, 1, 4, 1),
                children = [body]
            )
            batch = ESM_DE._oop_batch_lower([loop])
            return EXT_DE._de_axis_key(value, loop, (k,)), EXT_DE._de_axis_key(value, batch, 1, (k,))
        end
        # Each call makes its own counters, as each lane does.
        @test key(:inner) == key(:inner; inner = 4)
        @test all(key(:inner) .!= key(:counted))
        @test key(:enclosing) == key(:enclosing)
        @test all(key(:enclosing) .!= key(:enclosing; enclosing = 4))
        # The inner counter's leftover value equals the enclosing one's here.
        @test all(key(:inner) .!= key(:enclosing))
    end

    @testset "small observed-fill batches do not plan the whole map" begin
        # `m` materialized observeds of two cells, each one batch that reads two
        # donors in descending order and writes back to the map it read. The
        # literal exponent keeps the batches apart.
        compiler = ESM_DE._plan_with(ESM_DE._plan(:native); stencil = false)
        steps = Int[]
        for m in (16, 32)
            vars = Dict{String, Any}("u" => _de_state(shape = ["n"]))
            eqs = Dict{String, Any}[]
            total = 0
            for e in 1:m
                w = "w$e"
                vars[w] = _de_state(shape = ["pair"])
                cell = _de_o("^", _de_ix("u", _de_o("-", 2e + 1, "i")), e + 1)
                over = Dict("i" => Dict("from" => "pair"))
                faq(expr) = Dict("op" => "faq", "args" => Any[], "output_idx" => ["i"], "ranges" => over, "expr" => expr)
                push!(eqs, Dict("lhs" => w, "rhs" => faq(cell)))
                total = _de_o("+", total, _de_o("*", _de_ix(w, 1), _de_ix(w, 2)))
            end
            push!(eqs, Dict("lhs" => _de_ao(_de_Dt(_de_ix("u", "i"))), "rhs" => _de_ao(_de_o("*", _de_ix("u", "i"), total))))
            sets = merge(_de_nset(2m), Dict("pair" => Dict("kind" => "interval", "size" => 2)))
            doc = _de_doc("SmallFills", vars, eqs; index_sets = sets)
            ics = Dict("M.u[$i]" => 1 + 0.01i for i in 1:(2m))
            fo, u0, p, _, _ = _de_halo_build(doc, ics; compiler)
            fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
            @test sum(length(b.groups) for b in fo.rhs.mat_batches; init = 0) == m
            options = EXT_DE.DirectEmitOptions(; read = :always)
            d, _ = _de_compare("small fills, m = $m", fo, fi!, p, [(u0, 0.0)]; census = false, options)
            push!(steps, get(d.stats, :plan_steps, 0))
        end
        @test 0 < steps[2] <= 2.5steps[1]
    end

    @testset "a masked box over scalar producers plans one base" begin
        compiler = ESM_DE._plan_with(ESM_DE._plan(:native); oop_merge = false, stencil = false)
        steps, bases = Int[], Int[]
        for n in (48, 96)
            faq(idx, ranges, expr) = Dict(
                "op" => "faq", "args" => Any[], "output_idx" => idx, "ranges" => ranges, "expr" => expr
            )
            donor = Dict("op" => "const", "args" => Any[], "value" => collect((n - 1):-1:1))
            term = _de_o("ifelse", _de_o("<", "k", n), _de_ix("w", _de_ix(donor, "k")), 0)
            rhs = merge(faq(Any[], Dict("k" => [1, n]), term), Dict("semiring" => "sum_product"))
            over = Dict("j" => [1, n])
            doc = _de_doc(
                "MaskedProducers",
                Dict("u" => _de_state(shape = ["j"]), "w" => _de_state(shape = ["j"]), "y" => _de_state()),
                [
                    Dict("lhs" => "w", "rhs" => faq(["j"], over, _de_o("sin", _de_ix("u", "j")))),
                    Dict("lhs" => faq(["j"], over, _de_Dt(_de_ix("u", "j"))), "rhs" => faq(["j"], over, 0)),
                    Dict("lhs" => _de_Dt("y"), "rhs" => rhs),
                ]
            )
            ics = Dict("M.u[$j]" => 0.1j for j in 1:n)
            fo, u0, p, _, _ = _de_halo_build(doc, ics; compiler)
            fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
            @test sum(length(b.rest) for b in fo.rhs.mat_batches; init = 0) == n
            d, _ = _de_compare("masked producers, n = $n", fo, fi!, p, [(u0, 0.0)]; census = false)
            @test get(d.stats, :counted_reduce_box, 0) == 1
            push!(steps, get(d.stats, :plan_steps, 0)); push!(bases, get(d.stats, :canon_base, 0))
        end
        @test bases[1] == bases[2] > 0
        @test 0 < steps[2] <= 2steps[1]
    end

    @testset "scalar contraction with a computed constant gather" begin
        n = 8
        subscript = _de_o("ifelse", _de_o(">", "x", "k"), 1, 2)
        table = Dict("op" => "const", "args" => Any[], "value" => [2.0, 7.0])
        rhs = Dict{String, Any}(
            "op" => "faq", "args" => Any[], "output_idx" => Any[],
            "ranges" => Dict("k" => [1, n]), "semiring" => "sum_product",
            "expr" => _de_o("*", "k", _de_ix(table, subscript))
        )
        doc = _de_doc(
            "ComputedGather", Dict("x" => _de_state(), "y" => _de_state()),
            [Dict("lhs" => _de_Dt("x"), "rhs" => 0.0), Dict("lhs" => _de_Dt("y"), "rhs" => rhs)]
        )
        ics = Dict("M.x" => 4.5)
        fo, u0, p, _, vmap = _de_halo_build(doc, ics)
        fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
        @test any(entry -> last(entry).kind === ESM_DE._NK_CONTRACTION_LOOP, fo.rhs.rhs_list)
        u1 = copy(u0)
        u1[vmap["M.x"]] = -1.0
        options = EXT_DE.DirectEmitOptions(; read = :always, reduce_min = n)
        d, _ = _de_compare(
            "scalar contraction with a computed gather", fo, fi!, p, [(u0, 0.0), (u1, 0.0)];
            census = false, options
        )
        @test get(d.stats, :counted_reduce_box, 0) == 0
        @test get(d.stats, :const_gather_computed, 0) > 0
    end

    @testset "scalar batches keep host-guarded table reads lazy" begin
        n, terms = 4, 8
        cell = _de_ix("x", "i")
        table = Dict("op" => "const", "args" => Any[], "value" => collect(2.0:terms))
        row = _de_o("ifelse", _de_o(">", cell, "k"), _de_o("-", "k", 1), 2)
        rhs = Dict{String, Any}(
            "op" => "faq", "args" => Any[], "output_idx" => ["i"],
            "ranges" => Dict("i" => Dict("from" => "n"), "k" => [1, terms]),
            "semiring" => "sum_product",
            "expr" => _de_o("ifelse", _de_o(">", "k", 1), _de_ix(table, row), 1)
        )
        doc = _de_doc(
            "GuardedLookup", Dict("x" => _de_state(shape = ["n"])),
            [Dict("lhs" => _de_ao(_de_Dt(cell)), "rhs" => rhs)]; index_sets = _de_nset(n)
        )
        ics = Dict("M.x[$i]" => Float64(2i) for i in 1:n)
        compiler = ESM_DE._plan_with(ESM_DE._plan(:native); stencil = false)
        fo, u0, p, _, _ = _de_halo_build(doc, ics; compiler)
        fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
        @test fo.rhs.rhs_batches.n_batched == n
        d, _ = _de_compare("host-guarded batched lookup", fo, fi!, p, [(u0, 0.0)])
        @test get(d.stats, :scalar_batch, 0) == 1
    end

    @testset "a scalar batch reads more tables than the read planner's run cap" begin
        n = 12
        names = ["x$i" for i in 1:(2n)]
        tables = ["K$i" for i in 1:n]
        vars = Dict{String, Any}(
            (name => _de_state() for name in names)...,
            (name => _de_param([2.0i, -3.0i]) for (i, name) in enumerate(tables))...
        )
        eqs = [
            Dict(
                "lhs" => _de_Dt(name),
                "rhs" => _de_ix(table, _de_o("ifelse", _de_o(">", name, 0), 1, 2))
            ) for (name, table) in zip(names, repeat(tables, 2))
        ]
        for name in tables
            vars[name]["shape"] = ["n"]
        end
        doc = _de_doc("ManyTables", vars, eqs; index_sets = _de_nset(2))
        ics = Dict("M.$name" => (i <= n ? 1.0 : -1.0) for (i, name) in enumerate(names))
        fo, u0, p, _, _ = _de_halo_build(doc, ics)
        fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
        @test [length(g.slots) for g in fo.rhs.rhs_batches.groups] == [2n]
        d, _ = _de_compare("many interleaved table groups", fo, fi!, p, [(u0, 0.0), (-u0, 0.0)])
        @test get(d.stats, :const_gather_computed, 0) == n
        @test get(d.stats, Symbol("gather@rhs_scalar.x"), 0) == 1
    end

    # A counted sum past `reduce_min` is one term box, whose table is built
    # ahead of the guard that discards some of its entries.
    @testset "a counted box skips table reads its guard discards" begin
        n = 48
        table = Dict("op" => "const", "args" => Any[], "value" => collect(1.0:n))
        function tail(m, guarded)
            yes = guarded ? _de_ix(table, _de_o("+", "k", n + 1 - m)) : _de_o("neg", "x")
            return Dict{String, Any}(
                "op" => "faq", "args" => Any[], "output_idx" => Any[],
                "ranges" => Dict("k" => [1, n]), "semiring" => "sum_product",
                "expr" => _de_o("ifelse", _de_o("<", "k", m), yes, "x")
            )
        end
        for (bounds, guarded) in (((20,), true), ((20, 31), true), ((20, 31), false))
            names = ["y$i" for i in eachindex(bounds)]
            doc = _de_doc(
                "GuardedBox", Dict("x" => _de_state(), (y => _de_state() for y in names)...),
                [
                    Dict("lhs" => _de_Dt("x"), "rhs" => 0.0);
                    [Dict("lhs" => _de_Dt(y), "rhs" => tail(m, guarded)) for (y, m) in zip(names, bounds)]
                ]
            )
            fo, u0, p, _, _ = _de_halo_build(doc, Dict("M.x" => 0.5))
            fi!, _, _, _, _ = _de_halo_build(doc, Dict("M.x" => 0.5); form = :inplace, batch = false)
            d, _ = _de_compare("counted select, $(length(bounds)) lanes, table = $guarded", fo, fi!, p, [(u0, 0.0)])
            @test get(d.stats, :counted_reduce_box, 0) == 1
        end
    end

    @testset "scalar counted contraction skips inactive table reads" begin
        n = 8
        table = Dict("op" => "const", "args" => Any[], "value" => [2.0, 3.0, 5.0, 7.0])
        rhs = Dict{String, Any}(
            "op" => "faq", "args" => Any[], "output_idx" => Any[],
            "ranges" => Dict("k" => [1, n]), "semiring" => "sum_product",
            "expr" => _de_o("ifelse", _de_o("<=", "k", 4), _de_o("*", "x", _de_ix(table, "k")), 0)
        )
        doc = _de_doc(
            "GuardedScalar", Dict("x" => _de_state(), "y" => _de_state()),
            [Dict("lhs" => _de_Dt("x"), "rhs" => 0.0), Dict("lhs" => _de_Dt("y"), "rhs" => rhs)]
        )
        ics = Dict("M.x" => 3.0)
        fo, u0, p, _, _ = _de_halo_build(doc, ics)
        fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
        @test any(entry -> last(entry).kind === ESM_DE._NK_CONTRACTION_LOOP, fo.rhs.rhs_list)
        options = EXT_DE.DirectEmitOptions(; read = :always, reduce_min = n)
        d, _ = _de_compare("scalar guarded table", fo, fi!, p, [(u0, 0.0)]; census = false, options)
        @test get(d.stats, :counted_reduce_box, 0) == 1
        @test get(d.stats, :reduce, 0) == 1
    end

    @testset "scalar counted contraction skips a guarded out-of-bounds gather" begin
        n = 8
        table = Dict("op" => "const", "args" => Any[], "value" => collect(1.0:(n - 1)))
        weight = _de_o("ifelse", _de_o(">", "k", 1), _de_ix(table, _de_o("-", "k", 1)), 0)
        rhs = Dict{String, Any}(
            "op" => "faq", "args" => Any[], "output_idx" => Any[],
            "ranges" => Dict("k" => [1, n]), "semiring" => "sum_product",
            "expr" => _de_o("*", "k", weight, "x")
        )
        doc = _de_doc(
            "GuardedGather", Dict("x" => _de_state(), "y" => _de_state()),
            [Dict("lhs" => _de_Dt("x"), "rhs" => 0.0), Dict("lhs" => _de_Dt("y"), "rhs" => rhs)]
        )
        ics = Dict("M.x" => 2.0)
        fo, u0, p, _, _ = _de_halo_build(doc, ics)
        fi!, _, _, _, _ = _de_halo_build(doc, ics; form = :inplace, batch = false)
        @test any(entry -> last(entry).kind === ESM_DE._NK_CONTRACTION_LOOP, fo.rhs.rhs_list)
        options = EXT_DE.DirectEmitOptions(; read = :always, reduce_min = n)
        d, _ = _de_compare("scalar contraction with a guarded gather", fo, fi!, p, [(u0, 0.0)]; options)
        @test get(d.stats, :counted_reduce_box, 0) == 1
    end

    @testset "`log10`" begin
        fo, u0, p, _, _ = EarthSciAST.Internal.build(_de_log10doc(); form = :oop)
        fi!, _, _, _, _ = EarthSciAST.Internal.build(_de_log10doc())
        samples = [(copy(u0), t) for t in (0.0, 1.0)]
        _, cd_ = _de_compare("log10", fo, fi!, p, samples; census = true)
        # `log10` is a `log` and a `divide`, never a `log10` op (there is none).
        @test get(cd_, "log", 0) >= 1
    end

    @testset "`erf`, `erfc`, `loggamma` lower to CHLO; `gamma` refuses" begin
        fo, u0, p, _, _ = EarthSciAST.Internal.build(_de_specialdoc(); form = :oop)
        fi!, _, _, _, _ = EarthSciAST.Internal.build(_de_specialdoc())
        samples = [([0.75], 0.0), ([-1.5], 0.0), ([3.0], 1.0)]
        _, cd_ = _de_compare("special", fo, fi!, p, samples; rtol = 1.0e-13, census = true)
        @test get(cd_, "erf", 0) >= 1
        @test get(cd_, "erfc", 0) >= 1
        @test get(cd_, "lgamma", 0) >= 1

        fg, ug, pg, _, vg = EarthSciAST.Internal.build(_de_gammadoc(); form = :oop)
        dg = EXT_DE.direct_rhs(fg; var_map = vg)
        err = nothing
        try
            RX_DE.@compile sync = true dg(
                RX_DE.ConcreteRArray(copy(ug)), _de_dev(pg), RX_DE.ConcreteRNumber(0.0)
            )
        catch e
            err = e
        end
        de = _de_unwrap(err)
        @test de isa ESM_DE.DirectEmitError
        @test occursin("`gamma`", de.construct)
    end

    # A template call's body that reads its argument more than once, nested:
    # the inlined bodies put one caller node at every read, so a walk that emits
    # each reference emits the unfolded tree, exponential in the nesting. Each
    # node is emitted once per kernel run, so the program grows with the depth.
    @testset "nested template calls: each node emitted once" begin
        function nested(depth)
            e = _de_ix("c", "i")
            for _ in 1:depth
                e = Dict{String, Any}(
                    "op" => "apply_operator", "args" => Any[], "name" => "sq",
                    "bindings" => Dict{String, Any}("w" => e)
                )
            end
            d = _de_doc(
                "NT", Dict{String, Any}("c" => _de_state(shape = Any["n"])),
                Any[
                    Dict{String, Any}(
                        "lhs" => _de_ao(_de_Dt(_de_ix("c", "i"))),
                        "rhs" => _de_ao(_de_o("*", 1.0e-3, e)),
                    ),
                ];
                index_sets = _de_nset(6)
            )
            d["models"]["M"]["operators"] = Dict{String, Any}(
                "sq" => Dict{String, Any}(
                    "params" => Any["w"],
                    "body" => _de_o(
                        "ifelse", _de_o(">", "w", 0.0),
                        _de_o("-", _de_o("*", "w", "w"), _de_o("*", 0.5, "w")),
                        _de_o("*", 0.25, "w")
                    ),
                )
            )
            return d
        end
        nops = Dict{Int, Int}()
        for depth in (4, 8)
            fo, u0, p, _, _ = EarthSciAST.Internal.build(nested(depth); form = :oop)
            fi!, _, _, _, _ = EarthSciAST.Internal.build(nested(depth))
            u1 = collect(range(-0.4, 0.9; length = length(u0)))
            _, cd_ = _de_compare("nested_calls_$depth", fo, fi!, p, [(u1, 0.0)]; census = true)
            nops[depth] = sum(values(cd_))
        end
        # Unfolded, every level multiplies the program; once per node, four
        # more levels add a few dozen ops.
        @test nops[8] < 2 * nops[4]
    end

    # ---- prefix scans over slots the term build does not cover ---------------
    #
    # A STAGGERED strict prefix reduction — `c[i] = ⊕_{j < i} u[j]` with `i` over
    # the n+1 NODES of an axis and `j` over its n CENTRES — is how a cumulative
    # flux is spelled on a staggered grid (ReSEACT's diagnosed vertical air-mass
    # flux). `_scan_term_iters` (build_array_equation.jl) admits it and, by design, leaves the
    # LAST node uncovered by the term build: the fold writes every node but only
    # ever reads a slot into an accumulator it then discards, so nothing the
    # uncovered slot holds can reach an output.
    #
    # The emitter keeps a slot MAP, not a zeroed buffer, so that read arrives as
    # "nothing has written this slot". It is not a refusal: the interpreter reads the zero its freshly allocated
    # vector supplies, and the emitter must supply the same zero. What IS still
    # a refusal is a slot a LATER section writes, which is a mis-ordered level
    # plan — pinned below on the write plan itself.

    @testset "a staggered prefix scan over `du`'s uncovered last node" begin
        n = 12
        m = _de_scan_stag(n)
        foS, u0S, pS, _, vmS, rpS = ESM_DE.Internal.build(m; form = :oop)
        fiS!, _, _, _, _, _ = ESM_DE.Internal.build(m; form = :inplace)
        dgS = rpS.stats
        # The rewrite fired, and the fold is over the STATE equations (`du`).
        @test dgS.n_scan_folds == 1
        @test length(getfield(getfield(foS, :rhs), :scan_folds)) == 1
        @test getfield(getfield(foS, :rhs), :n_total) ==
            getfield(getfield(foS, :rhs), :n_states)   # nothing materialized
        u = _de_seed(length(u0S))
        samples = [(copy(u), 0.0), (u .* 1.5 .- 0.05, 3.25)]
        _de_compare("scan_staggered_du", foS, fiS!, pS, samples; census = false)
        # The last node really is the running total of every centre — a program
        # that stopped one step short, or that refused, would not get here.
        d = EXT_DE.direct_rhs(foS; var_map = vmS)
        xla = RX_DE.@compile sync = true d(
            RX_DE.ConcreteRArray(copy(u)),
            _de_dev(pS), RX_DE.ConcreteRNumber(0.0)
        )
        du = Array(
            xla(
                RX_DE.ConcreteRArray(copy(u)), _de_dev(pS),
                RX_DE.ConcreteRNumber(0.0)
            )
        )
        terms = Float64[u[vmS["M.u[$j]"]] for j in 1:n]
        @test du[vmS["M.c[1]"]] == 0.0
        @test du[vmS["M.c[$(n + 1)]"]] ≈ sum(terms) rtol = 1.0e-13
    end

    @testset "a staggered prefix scan over a materialized observed's buffer" begin
        n = 9
        m, isets = _de_scan_stag_obs(n)
        ics = Dict("M.u[$j]" => 0.4 * j - 1.3 for j in 1:n)
        foO, u0O, pO, _, vmO, rpO = ESM_DE.Internal.build(
            m;
            index_sets = isets, initial_conditions = ics, form = :oop
        )
        fiO!, _, _, _, _, _ = ESM_DE.Internal.build(
            m;
            index_sets = isets, initial_conditions = ics, form = :inplace
        )
        dgO = rpO.stats
        rO = getfield(foO, :rhs)
        # `Mz` is materialized, its fill carries the fold, and the fold's slots
        # are in the EXTENDED map — the ReSEACT shape, not the `du` one.
        @test dgO.n_mat_array_obs == 1
        @test dgO.n_mat_array_cells == n + 1
        @test dgO.n_scan_folds == 1
        @test isempty(getfield(rO, :scan_folds))
        matO = getfield(rO, :mat_levels)
        @test sum(length(lvl.scans) for lvl in matO) == 1
        # The uncovered slot: the fold's last position in its (single) lane, and
        # no fill kernel of the level lists it as an output.
        SO = first(lvl for lvl in matO if !isempty(lvl.scans)).scans[1]
        @test SO.len == n + 1 && length(SO.slots) == n + 1 && !SO.inclusive
        lastslot = SO.slots[end]
        @test lastslot > getfield(rO, :n_states)
        @test !any(lastslot in pl.out_slots for lvl in matO for pl in lvl.plans)
        samples = [(copy(u0O), 0.0), (u0O .* 0.7 .+ 0.11, 9.5)]
        _de_compare("scan_staggered_obs", foO, fiO!, pO, samples; census = false)
    end

    @testset "the write plan: a zero this section may take, a later level refused" begin
        # `_de_unwritten` is the whole decision, and it needs no MLIR context.
        M = EXT_DE._DEMap(6)
        EXT_DE._de_mark!(M, (2, 3), Int32(2))      # written at level 2
        EXT_DE._de_mark!(M, (5,), Int32(7))        # written at level 7
        secs = ["materialization level $k" for k in 1:8]
        unw(M, s, sec, name) = EXT_DE._de_unwritten(M, s, sec, name, secs, "the rule")
        # Nothing writes slot 1: a zero, whatever section is reading.
        @test unw(M, 1, Int32(1), "x") === nothing
        @test unw(M, 1, Int32(8), "x") === nothing
        # Slot 2's writer is THIS section, still running (the in-place scan).
        @test unw(M, 2, Int32(2), "x") === nothing
        # Slot 5 is written at level 7: from level 2 that is a later section.
        err = nothing
        try
            unw(M, 5, Int32(2), "Mz[10]")
        catch e
            err = e
        end
        @test err isa ESM_DE.DirectEmitError
        @test occursin("read-before-write", err.construct)
        @test occursin("Mz[10]", err.detail)
        @test occursin("materialization level 7", err.detail)   # names the writer
        @test occursin("materialization level 2", err.detail)   # and the reader
        # From level 7 itself, and from anything after it, the same slot is a zero.
        @test unw(M, 5, Int32(7), "Mz[10]") === nothing
        @test unw(M, 5, Int32(8), "Mz[10]") === nothing
    end

    @testset "the hard-error path names the construct and the rule" begin
        fo, u0, p, _, vmap = EarthSciAST.Internal.build(_de_unsupported_op(); form = :oop)
        @test _de_malform_divide!(fo) >= 1
        d = EXT_DE.direct_rhs(fo; var_map = vmap)
        ur = RX_DE.ConcreteRArray(copy(u0))
        tr = RX_DE.ConcreteRNumber(0.0)
        pr = _de_dev(p)
        err = nothing
        try
            RX_DE.@compile sync = true d(ur, pr, tr)
        catch e
            err = e
        end
        de = _de_unwrap(err)
        @test de isa ESM_DE.DirectEmitError
        @test de.code == ESM_DE.E_DIRECT_EMIT_UNSUPPORTED
        # the construct: the operator and its arity, in the IR's own vocabulary
        @test occursin("`/`", de.construct)
        @test occursin("3 arguments", de.construct)
        # the rule: the state equation it came from, named by the var_map
        @test occursin("state equation", de.rule)
        @test occursin("y", de.rule)
        msg = sprint(showerror, de)
        @test occursin("E_DIRECT_EMIT_UNSUPPORTED", msg)
        @test occursin("`/`", msg)
        @test occursin("y", msg)
        println("  refusal message: ", msg)

        # WITHOUT a var_map the rule still names the slot, so the refusal is
        # never anonymous.
        d2 = EXT_DE.direct_rhs(fo)
        err2 = nothing
        try
            RX_DE.@compile sync = true d2(ur, pr, tr)
        catch e
            err2 = e
        end
        de2 = _de_unwrap(err2)
        @test de2 isa ESM_DE.DirectEmitError
        @test occursin("flat slot", de2.rule)

        # And a HOST call says so rather than failing somewhere in MLIR.
        @test_throws ESM_DE.DirectEmitError d(copy(u0), p, 0.0)
    end

    # ---- reverse-mode autodiff, and `p` as a real program input -------------
    #
    # An adjoint step needs BOTH vector-Jacobian products of the right-hand side:
    # ∂/∂u (the state VJP) and ∂/∂p (the parameter one). Both are asserted here
    # against CENTRAL DIFFERENCES on `f!`, the evaluator, at the same point.
    #
    # Finite differences rather than host ForwardDiff for two reasons: this file
    # runs standalone from the adapter's Reactant environment, which carries no
    # AD package (see CONTRIBUTING.md); and a reference computed by a DIFFERENT
    # method than the thing under test is the stronger check. The ForwardDiff
    # half of the chain is pinned host-side in test/parameter_gradient_test.jl,
    # against these same central differences.
    #
    # THE TOLERANCE IS 1e-6, which is what central differences at
    # h = 1e-6·max(|θ|,1) are worth on this model (~1e-9 truncation), and is a
    # real assertion about the VALUE rather than a rounding allowance. XLA also
    # reassociates sums and contracts multiply-adds into FMAs — both
    # value-changing, both the point of compiling — and differentiating amplifies
    # that, so equality would be asserting that XLA did not optimize.
    #
    # Enzyme is a dependency OF Reactant, not of this environment, so it is
    # reached through `Reactant.Enzyme`.
    @testset "reverse-mode ∂/∂p and ∂/∂u agree with the host" begin
        EZ = RX_DE.Enzyme
        N = 12
        fo, u0, p, _, _ = EarthSciAST.Internal.build(_de_rd(N); form = :oop)
        fi!, _, _, _, _ = EarthSciAST.Internal.build(_de_rd(N))
        syms = keys(p)
        pv0 = collect(Float64, values(p))
        u = Float64[0.6sin(0.7k) + 1.2 for k in 1:N]
        t = 0.37
        # A non-uniform weight, so the functional is not `sum`: a plain sum can
        # hide a per-cell sign or ordering error by cancellation.
        w = Float64[1.0 + 0.05k for k in 1:N]

        # The host answers, by central differences on `f!`.
        hobj(uu, q) = sum(w .* _de_ip(fi!, uu, q, t))
        function _cdiff(f, x0)
            g = similar(x0)
            for k in eachindex(x0)
                h = 1.0e-6 * max(abs(x0[k]), 1.0)
                hi = copy(x0); hi[k] += h
                lo = copy(x0); lo[k] -= h
                g[k] = (f(hi) - f(lo)) / (2h)
            end
            g
        end
        g_p = _cdiff(θ -> hobj(u, NamedTuple{syms}(Tuple(θ))), pv0)
        g_u = _cdiff(uu -> hobj(uu, p), u)
        # Teeth: a build that froze the parameters would return zeros here and
        # still satisfy every agreement test below.
        @test all(isfinite, g_p) && all(!iszero, g_p)
        @test all(isfinite, g_u) && all(!iszero, g_u)

        d = EXT_DE.direct_rhs(fo)
        obj(uu, q, tt) = sum(w .* d(uu, q, tt))
        ur = RX_DE.ConcreteRArray(copy(u))
        pr = _de_dev(p)
        tr = RX_DE.ConcreteRNumber(t)

        gp = (uu, q, tt) -> EZ.gradient(
            EZ.Reverse, obj, EZ.Const(uu), q,
            EZ.Const(tt)
        )[2]
        xp = RX_DE.@compile sync = true gp(ur, pr, tr)
        got_p = [Float64(getfield(xp(ur, pr, tr), sym)) for sym in syms]
        @test isapprox(got_p, g_p; rtol = 1.0e-6)

        gu = (uu, q, tt) -> EZ.gradient(
            EZ.Reverse, obj, uu, EZ.Const(q),
            EZ.Const(tt)
        )[1]
        xu = RX_DE.@compile sync = true gu(ur, pr, tr)
        @test isapprox(Array(xu(ur, pr, tr)), g_u; rtol = 1.0e-6)
    end

    @testset "`p` is a REAL program input, not a baked-in constant" begin
        # The silent-staleness trap for parameters, and the reason a sweep costs
        # ONE compile: `_de_param` folds a host `Real` but keeps a
        # `ConcreteRNumber` as an input (emit.jl). Compile once, then hand the
        # SAME program different values and check the answer follows — pinned in
        # BOTH directions, the way `t` is, since a baked-in `p` returns the same
        # plausible numbers for ever with no error.
        N = 12
        fo, u0, p, _, _ = EarthSciAST.Internal.build(_de_rd(N); form = :oop)
        fi!, _, _, _, _ = EarthSciAST.Internal.build(_de_rd(N))
        syms = keys(p)
        pv0 = collect(Float64, values(p))
        nt(pv) = NamedTuple{syms}(Tuple(pv))
        u = Float64[0.6sin(0.7k) + 1.2 for k in 1:N]
        ur = RX_DE.ConcreteRArray(copy(u))
        tr = RX_DE.ConcreteRNumber(0.25)

        d = EXT_DE.direct_rhs(fo)
        xla = RX_DE.@compile sync = true d(ur, _de_dev(p), tr)
        a = Array(xla(ur, _de_dev(p), tr))
        @test isapprox(a, _de_ip(fi!, u, p, 0.25); rtol = 1.0e-12, atol = 0.0)

        pv2 = copy(pv0)
        pv2[findfirst(==(Symbol("M.k_diff")), collect(syms))] *= 2.0
        b = Array(xla(ur, _de_dev(nt(pv2)), tr))           # no recompile
        # It MOVED (so it was not frozen) …
        @test !isapprox(a, b; rtol = 1.0e-12)
        @test maximum(abs, b .- a) > 1.0e-6
        # … to the right place …
        @test isapprox(b, _de_ip(fi!, u, nt(pv2), 0.25); rtol = 1.0e-12, atol = 0.0)
        # … and back again: no hysteresis in the compiled program.
        @test Array(xla(ur, _de_dev(p), tr)) == a
    end

    @testset "reverse mode through a `@trace while` region (BROKEN upstream)" begin
        # An upstream tripwire, kept from the retired traced-emitter suite
        # (Reactant.jl #3218 / Enzyme-JAX #2939's neighbourhood; see
        # UPSTREAM_ISSUES.md). NOT an EarthSciAST loop — the smallest possible
        # `Reactant.@trace while`, a FIXED trip count, no adaptivity, no model.
        # It is reduced this far precisely so that when it flips green there is
        # no doubt what got fixed.
        EZ = RX_DE.Enzyme
        H, NSTEP, k0 = 0.01, 20, 0.7
        u = Float64[0.6sin(0.7k) + 1.2 for k in 1:12]
        # `u ← u(1 + kH)` NSTEP times, so the loop computes
        # `Σu·(1+kH)^NSTEP` and its k-derivative is closed form — no AD package
        # needed for the reference, and no truncation error in it either.
        gref = sum(u) * NSTEP * H * (1 + k0 * H)^(NSTEP - 1)

        function traced(uu, k, nlim)
            i = zero(k)
            RX_DE.@trace while i < nlim
                uu = uu .+ k .* uu .* H
                i = i + one(k)
            end
            return sum(uu)
        end

        ur = RX_DE.ConcreteRArray(copy(u))
        kr = RX_DE.ConcreteRNumber(k0)
        nr = RX_DE.ConcreteRNumber(Float64(NSTEP))

        # FORWARD mode crosses it exactly — a real, passing test, and the reason
        # the `@test_broken` below is about REVERSE mode rather than about
        # `@trace while` being untraceable.
        fwd = (uu, k, n) -> EZ.autodiff(
            EZ.Forward, traced, EZ.Const(uu),
            EZ.Duplicated(k, one(k)), EZ.Const(n)
        )[1]
        xf = RX_DE.@compile sync = true fwd(ur, kr, nr)
        @test isapprox(Float64(xf(ur, kr, nr)), gref; rtol = 1.0e-8)

        # REVERSE mode does not.
        rev = (uu, k, n) -> EZ.gradient(
            EZ.Reverse, traced, EZ.Const(uu), k,
            EZ.Const(n)
        )[2]
        @test_broken begin
            xg = RX_DE.@compile sync = true rev(ur, kr, nr)
            isapprox(Float64(xg(ur, kr, nr)), gref; rtol = 1.0e-8)
        end
    end
end
