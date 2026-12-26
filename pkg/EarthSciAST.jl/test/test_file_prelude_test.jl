# Every test file carries the prelude it uses.
#
# testutils.jl documents that each file "still runs standalone
# (`julia --project -e 'using EarthSciAST, Test; include("test/<file>")'`) AND
# under runtests.jl". Under runtests.jl a file can violate that and pass anyway:
# `runtests.jl` opens with `using Test` / `using EarthSciAST` / `using JSON3` /
# `include("testutils.jl")`, and 200 more includes follow, so by the time any
# given file runs, almost every name it might want is already in `Main`. Borrow
# one and nothing notices — until someone runs that file on its own (the
# documented way to verify Julia here, since the full test target hangs on the
# shared depot lock) and it dies on an `UndefVarError` before the first
# assertion. Eleven files had drifted that way before this check existed.
#
# So: for each file, what does it USE, and does it IMPORT that?
#
#   1. a `@test…` / `@inferred` macro          ⇒ `using Test`
#   2. an include of a shared helper file      ⇒ `using Test` ABOVE that line —
#      testutils.jl expands a `@test` of its own as it is included, and
#      dual_helpers.jl includes testutils.jl, so this one is an ordering
#      requirement, not just a presence one
#   3. a name a shared helper file defines     ⇒ the include of that file:
#      `include("testutils.jl")` or `include("dual_helpers.jl")`
#   4. `SomeModule.something`, where the name
#      is a package this project declares      ⇒ `using SomeModule`
#
# Only the list of shared helper files (`_PRELUDE_SHARED_FILES`) is written down
# here. The names in (3) are read out of those files, the modules they import
# (and therefore hand to their includer, which is why (4) does not fire on a file
# that includes one) are read out of them too, and the package names in (4) out of
# Project.toml's `[deps]` / `[weakdeps]` / `[extras]` plus the package's own
# `name` — so a new helper or a new test dependency is covered the day it lands.
#
# SCOPE is every `test/*.jl` and every `test/mtk/*.jl` (the separate
# ModelingToolkit / Catalyst suite, whose files reach the prelude as
# `include("../testutils.jl")`) except the two `runtests.jl` drivers, which
# establish the preamble rather than need one. There is no
# skip list: an included FRAGMENT (testutils.jl, dual_helpers.jl,
# zero_alloc_harness.jl, the two Reactant files) is held to the same bar as an
# entry point, because a fragment that imports what it uses costs nothing and a
# fragment that does not is one `include` away from being the next silent
# failure.
#
# WHAT THIS CANNOT CATCH. It is static: it verifies the prelude is PRESENT, not
# that the file actually runs in a fresh process. A module reached dynamically
# (`getfield(Main, :JSON3)`, a name interpolated into `@eval`, a macro that
# expands to a reference) is invisible to it, and so is a missing import behind
# any construct the parser does not surface as a qualified reference. It also
# says nothing about whether the file's ASSERTIONS pass.
#
# The evidence for it is agreement, on the case that motivated it, with actually
# running files in fresh processes: every file it flagged and this environment
# could run did fail standalone with the named `UndefVarError`, every one passed
# standalone once the named line was added, and the handful run as controls
# (files it does NOT flag, including one that reaches `JSON3` only through the
# prelude it includes) ran clean. That is agreement on ~15 files, not a sweep of
# all 220 — a measurement, not a guarantee about the next file.
#
# If this fails, add the line it names. Do not narrow the docstring.

# `Test` and nothing else: this file reads the tree, it does not build anything.
# It does not include testutils.jl either — it uses none of those helpers, and an
# import a file does not need is the other half of the habit this check is about.
using Test

const _PRELUDE_TEST_DIR = @__DIR__
const _PRELUDE_PKG_DIR = normpath(joinpath(_PRELUDE_TEST_DIR, ".."))
# The ModelingToolkit / Catalyst, Reactant and EarthSciIntegrator suites: each
# its own driver and environment, the same two invariants (see
# test/mtk/runtests.jl, test/reactant/runtests.jl and
# test/integrator/runtests.jl).
const _PRELUDE_MTK_DIR = joinpath(_PRELUDE_TEST_DIR, "mtk")
const _PRELUDE_REACTANT_DIR = joinpath(_PRELUDE_TEST_DIR, "reactant")
const _PRELUDE_INTEGRATOR_DIR = joinpath(_PRELUDE_TEST_DIR, "integrator")
const _PRELUDE_SUBSUITES = (_PRELUDE_MTK_DIR, _PRELUDE_REACTANT_DIR, _PRELUDE_INTEGRATOR_DIR)

# The shared helper files a test file includes for the names they define:
# `include("testutils.jl")` from this directory, `include("../testutils.jl")`
# from a sub-suite's.
const _PRELUDE_SHARED_FILES = ("testutils.jl", "dual_helpers.jl")

# ---------------------------------------------------------------------------
# AST walk. `Meta.parseall` reads a file without running it, so the scan sees
# the file as Julia does rather than as a regex does — a `@test` inside a
# comment or a docstring is simply not in the tree.
# ---------------------------------------------------------------------------

"""
    _def_name(x) -> Union{Symbol, Nothing}

The name a definition binds, given its left-hand side (`f(x) where {T}`, `x::Int`,
`x`) or a whole `struct` expression. `nothing` where it binds none: a method on
the instances of a type, `(r::T)(x) = …`, names no function.
"""
function _def_name(x)
    x isa Symbol && return x
    x isa Expr && !isempty(x.args) || return nothing
    if x.head === :call
        callee = x.args[1]
        return Meta.isexpr(callee, :(::)) ? nothing : _def_name(callee)
    elseif x.head === :struct           # `struct mutable name body`
        name = x.args[2]
        while Meta.isexpr(name, (:(<:), :curly))
            name = name.args[1]
        end
        return _def_name(name)
    elseif x.head in (:where, :(::))
        return _def_name(x.args[1])
    end
    return nothing
end

"""
    _prelude_facts(path) -> NamedTuple

What one test file imports, uses and defines.

  * `bound`     — module names the file brings into scope (`using M`,
                  `import M`, `import M as N` ⇒ `N`). A `using M: x` binds `x`
                  and NOT `M`, and is deliberately not counted: a file that
                  writes `M.something` after `using M: x` really is missing an
                  import (checked — Julia leaves `M` undefined there).
  * `macros`    — every macro the file calls, by name (`Symbol("@testset")`).
  * `qualified` — every `M` appearing as `M.something`.
  * `includes`  — every literal `include("…")` target.
  * `defined`   — every name the file itself binds, so a local helper that
                  happens to share a shared helper's name is not counted as borrowing
                  it, and an alias (`const ESM = EarthSciAST`) is not read as a
                  missing import.
  * `symbols`   — every symbol anywhere in the tree, for the shared-helper check.
"""
function _prelude_facts(path::AbstractString)
    bound = Set{Symbol}()
    macros = Set{Symbol}()
    qualified = Set{Symbol}()
    includes = Set{String}()
    defined = Set{Symbol}()
    symbols = Set{Symbol}()

    # `Expr(:., :M)` inside a using/import clause; `Expr(:as, clause, :N)`.
    function modname(e)
        e isa Expr || return nothing
        e.head === :. && !isempty(e.args) && e.args[1] isa Symbol && return e.args[1]
        return nothing
    end
    function walk_useclause(e)
        e isa Expr || return
        if e.head === :as
            length(e.args) == 2 && e.args[2] isa Symbol && push!(bound, e.args[2])
            return                      # `import M as N` binds N, not M
        elseif e.head === :(:)          # `using M: x` — binds x, not M
            return
        end
        m = modname(e)
        return m === nothing || push!(bound, m)
    end

    function walk(e)
        e isa Symbol && (push!(symbols, e); return)
        e isa Expr || return
        if e.head in (:using, :import)
            for a in e.args
                walk_useclause(a)
            end
            return                      # the clause itself is not a reference
        elseif e.head === :macrocall && !isempty(e.args) && e.args[1] isa Symbol
            push!(macros, e.args[1])
        elseif e.head === :. && length(e.args) == 2 &&
                e.args[1] isa Symbol && e.args[2] isa QuoteNode
            push!(qualified, e.args[1])
        elseif e.head === :call && !isempty(e.args) && e.args[1] === :include &&
                length(e.args) >= 2 && e.args[2] isa AbstractString
            push!(includes, String(e.args[2]))
        elseif e.head in (
                :function, :macro, :(=), :const, :struct, :abstract,
                :global, :local,
            )
            n = _def_name(e.head === :struct ? e : isempty(e.args) ? nothing : e.args[1])
            n === nothing || push!(defined, n)
        end
        for a in e.args
            walk(a)
        end
        return
    end

    walk(Meta.parseall(read(path, String); filename = path))
    return (; bound, macros, qualified, includes, defined, symbols)
end

"""
    _shared_file_names(path) -> Set{Symbol}

The names the shared helper file at `path` defines, read from the file — so a
helper added there is covered without touching this one.

TOP-LEVEL definitions only. A shared file wraps its body in an
`if !isdefined(…)` guard, so the walk descends through `block`/`if` and stops at
the first definition: a local `x` inside `_stencil_model`'s body is not a name
anyone can borrow, and counting it would flag every file in the tree that
happens to use an `x`.
"""
function _shared_file_names(path::AbstractString)
    out = Set{Symbol}()
    function toplevel(e)
        e isa Expr || return
        if e.head in (:toplevel, :block, :if, :module)
            for a in e.args
                toplevel(a)
            end
        elseif e.head === :const && !isempty(e.args)
            toplevel(e.args[1])
        elseif e.head in (:function, :macro, :(=), :struct)
            n = _def_name(e.head === :struct ? e : e.args[1])
            n === nothing || push!(out, n)
        end
        return
    end
    toplevel(Meta.parseall(read(path, String); filename = path))
    # `ESM_…_LOADED` is a file's include guard, not a helper.
    return filter!(n -> !occursin(r"^ESM_\w+_LOADED$", String(n)), out)
end

"""
    _declared_packages() -> Set{Symbol}

Every package name this project declares — `[deps]`, `[weakdeps]` and
`[extras]` of Project.toml, plus the package's own `name` — and every `[deps]`
entry of the sub-suites' environments (test/mtk/, test/reactant/,
test/integrator/). A `Mod.` reference
to anything outside this set is some local alias or a submodule, not an import
this check has an opinion about.
"""
function _declared_packages()
    out = Set{Symbol}()
    for project in (
            joinpath(_PRELUDE_PKG_DIR, "Project.toml"),
            (joinpath(d, "Project.toml") for d in _PRELUDE_SUBSUITES)...,
        )
        _declared_packages!(out, project)
    end
    return out
end

function _declared_packages!(out::Set{Symbol}, project::AbstractString)
    section = ""
    for line in eachline(project)
        s = strip(line)
        if startswith(s, "[")
            section = s
        elseif section in ("[deps]", "[weakdeps]", "[extras]")
            m = match(r"^([A-Za-z_][A-Za-z0-9_]*)\s*=", s)
            m === nothing || push!(out, Symbol(m.captures[1]))
        elseif isempty(section)
            m = match(r"^name\s*=\s*\"([^\"]+)\"", s)
            m === nothing || push!(out, Symbol(m.captures[1]))
        end
    end
    return out
end

"""
    _shared_files() -> Dict{String, NamedTuple}

What an include of each of the `_PRELUDE_SHARED_FILES` brings into the INCLUDING
module, read from the files themselves:

  * `names`    — the helpers it defines (`_shared_file_names`).
  * `gives`    — the modules its own `using` lines import. `include` is textual,
                 so those land in the includer's scope: a file that includes
                 testutils.jl and then writes `JSON3.read` is not borrowing
                 anything it has no claim to.
  * `includes` — the other shared files it includes, which come with it.

`Test` is deliberately NOT in `gives` even though every shared file imports it.
testutils.jl expands a `@test` of its own, and macro expansion happens when
the file is INCLUDED — so `Test` has to be in scope BEFORE the include, which
makes it a precondition of the prelude rather than something the prelude
supplies. (This is the hazard api_surface_test.jl's header already documents.)
"""
function _shared_files()
    return Dict(
        map(_PRELUDE_SHARED_FILES) do file
            path = joinpath(_PRELUDE_TEST_DIR, file)
            f = _prelude_facts(path)
            file => (;
                names = _shared_file_names(path),
                gives = setdiff(f.bound, Set([:Test])),
                includes = _shared_includes(f),
            )
        end
    )
end

# The shared helper files among a file's literal includes, by either spelling.
_shared_includes(facts) =
    [s for s in _PRELUDE_SHARED_FILES if s in facts.includes || "../" * s in facts.includes]

_is_test_macro(m::Symbol) =
    (startswith(String(m), "@test") || String(m) == "@inferred")

# Line of the first `using Test`, and line and name of the first shared helper
# file included, or `nothing`. Read from the text rather than the AST because what
# matters here is ORDER, and a line number is the honest unit for that.
function _prelude_lines(path::AbstractString)
    using_test = nothing
    shared = nothing
    for (i, line) in enumerate(eachline(path))
        startswith(lstrip(line), "#") && continue
        using_test === nothing && occursin(r"^\s*using\s+Test\b", line) && (using_test = i)
        if shared === nothing
            m = match(r"include\(\"(?:\.\./)?([^\"/]+)\"\)", line)
            m === nothing || m.captures[1] ∉ _PRELUDE_SHARED_FILES ||
                (shared = (i, m.captures[1]))
        end
    end
    return (using_test, shared)
end

"""
    _missing_prelude(path, shared, pkgs) -> Vector{String}

The lines `path` should carry and does not, each spelled as the line to add.
`shared` is `_shared_files()`, `pkgs` is `_declared_packages()`.
"""
function _missing_prelude(path::AbstractString, shared::AbstractDict, pkgs::Set{Symbol})
    f = _prelude_facts(path)
    direct = _shared_includes(f)
    # dual_helpers.jl already loads testutils.jl. Avoid parsing it twice.
    @test !("dual_helpers.jl" in direct && "testutils.jl" in direct) ||
        error("$path should remove its direct include of testutils.jl")
    included = union(direct, (shared[s].includes for s in direct)...)
    missing_lines = String[]

    # (1) a Test macro of its own, or (2) a shared include, which expands one.
    if :Test ∉ f.bound && (any(_is_test_macro, f.macros) || !isempty(direct))
        push!(missing_lines, "using Test")
    elseif !isempty(direct)
        ut, first_shared = _prelude_lines(path)
        ut === nothing || first_shared === nothing || ut < first_shared[1] ||
            push!(
            missing_lines,
            "using Test   # MOVE it above the $(first_shared[2]) include on " *
                "line $(first_shared[1]); the include expands a `@test`"
        )
    end

    # (3) a name a shared file defines, without the include that defines it.
    up = dirname(path) in _PRELUDE_SUBSUITES ? "../" : ""
    for s in _PRELUDE_SHARED_FILES
        s in included && continue
        borrowed = sort!(String.(collect(setdiff(intersect(f.symbols, shared[s].names), f.defined))))
        isempty(borrowed) ||
            push!(missing_lines, "include(\"$(up)$(s)\")   # uses " * join(borrowed, ", "))
    end

    # (4) `SomeModule.something` for a package this project declares, unless the
    #     file imports it or a shared file it includes already did.
    for m in sort!(collect(intersect(f.qualified, pkgs)))
        m in f.bound || m in f.defined || any(s -> m in shared[s].gives, included) ||
            push!(missing_lines, "using $(m)")
    end
    return missing_lines
end

@testset "every test file carries the prelude it uses" begin
    shared = _shared_files()
    tu_names, tu_gives = shared["testutils.jl"]
    dual_names, dual_gives = shared["dual_helpers.jl"]
    pkgs = _declared_packages()
    @test :TESTUTILS_REPO_ROOT in tu_names && :_require_fixture in tu_names
    # A struct is a name its file defines; a method on its instances is not.
    @test :UntypedRhs in tu_names && :ConstProvider in tu_names
    @test :rhs ∉ tu_names
    @test :dual_derivative in dual_names && :dual_derivative ∉ tu_names
    @test :seeded_dual in dual_names
    @test :rhs_jacobian in dual_names && :rhs_jacobian ∉ tu_names
    @test !any(n -> endswith(String(n), "_LOADED"), union(tu_names, dual_names))
    @test :JSON3 in tu_gives && :Test ∉ tu_gives
    @test :ForwardDiff in dual_gives && :ForwardDiff ∉ tu_gives
    @test shared["dual_helpers.jl"].includes == ["testutils.jl"]
    @test :Test in pkgs && :EarthSciAST in pkgs   # Project.toml was really read

    sweep(dir) = [
        joinpath(dir, f) for f in sort!(readdir(dir))
            if endswith(f, ".jl") && f != "runtests.jl"
    ]
    files = vcat(map(sweep, (_PRELUDE_TEST_DIR, _PRELUDE_SUBSUITES...))...)
    @test count(f -> dirname(f) == _PRELUDE_TEST_DIR, files) > 100   # the sweep is not vacuous
    @test count(f -> dirname(f) == _PRELUDE_MTK_DIR, files) > 10     # …in any suite
    @test count(f -> dirname(f) == _PRELUDE_REACTANT_DIR, files) >= 5
    @test count(f -> dirname(f) == _PRELUDE_INTEGRATOR_DIR, files) >= 1

    offenders = String[]
    for f in files
        lines = _missing_prelude(f, shared, pkgs)
        isempty(lines) && continue
        push!(
            offenders,
            "  $(relpath(f, _PRELUDE_TEST_DIR))\n" *
                join(("      add: " * l for l in lines), "\n")
        )
    end

    @test isempty(offenders) || error(
        "$(length(offenders)) test file(s) use a name they do not import, so " *
            "they run only under runtests.jl and fail standalone " *
            "(testutils.jl documents that both must work). Add the line named:\n" *
            join(offenders, "\n")
    )
end

# ── …and runtests.jl names every test file ──────────────────────────────────
#
# The sibling failure, and the one that has no symptom at all: a `*_test.jl`
# that `runtests.jl` never includes. It passes standalone, it reads like part of
# the suite, and CI — which runs `Pkg.test()`, i.e. `runtests.jl` — never
# executes a line of it. `compiler_selection_test.jl` sat that way through the
# whole compiler-selection branch: the closed vocabulary, the strict tier report
# and the native-versus-interpreter agreement, none of it run.
#
# The check is textual on purpose: a driver names each file as a string in its
# file table. A group a run leaves out (`ESM_TEST_GROUPS`) still NAMES its
# files, which is the property being pinned — that the driver knows the file
# exists.
#
# Every suite, each against its own driver: test/runtests.jl (`Pkg.test()`) for
# this directory, test/mtk/runtests.jl (the ModelingToolkit CI workflow) for
# test/mtk/, test/reactant/runtests.jl (the XLA CI workflow) for test/reactant/,
# test/integrator/runtests.jl (conformance-testing.yml's `julia-integrator`
# job) for test/integrator/.

# Files in test/ that another suite runs on purpose, so test/runtests.jl must
# not name them. Each entry says where it runs.
const _PRELUDE_RUN_ELSEWHERE = [
    # The `julia-checks` CI job, in test/invalidations/Project.toml, where the
    # package's precompile workload is on.
    "invalidations_test.jl",
]

@testset "runtests.jl names every test file: $(suite)" for (suite, dir, at_least) in (
        ("test/", _PRELUDE_TEST_DIR, 100),
        ("test/mtk/", _PRELUDE_MTK_DIR, 10),
        ("test/reactant/", _PRELUDE_REACTANT_DIR, 4),
        ("test/integrator/", _PRELUDE_INTEGRATOR_DIR, 0),
    )
    driver = read(joinpath(dir, "runtests.jl"), String)
    named = Set{String}(m.captures[1] for m in eachmatch(r"\"([^\"/]+_test\.jl)\"", driver))
    @test length(named) > at_least                 # the driver was really read
    files = sort!(filter(f -> endswith(f, "_test.jl"), readdir(dir)))
    @test length(files) > at_least                 # the sweep is not vacuous
    dir == _PRELUDE_TEST_DIR && setdiff!(files, _PRELUDE_RUN_ELSEWHERE)
    orphans = [f for f in files if !(f in named)]
    @test isempty(orphans) || error(
        "$(length(orphans)) test file(s) are never included by $(suite)runtests.jl, " *
            "so CI never runs them:\n" *
            join(("  " * f for f in orphans), "\n")
    )
end

# ── …once, with a class ─────────────────────────────────────────────────────
#
# test/runtests.jl gives each file outside the `:contract` group a class,
# `:fixture` or `:private` (its header defines them), which `ESM_TEST_SCOPE`
# selects on. The table is evaluated on its own, without running the driver.
@testset "runtests.jl lists each test file once, with a class" begin
    driver = Meta.parseall(read(joinpath(_PRELUDE_TEST_DIR, "runtests.jl"), String))
    table = only(
        e.args[1].args[2] for e in driver.args
            if Meta.isexpr(e, :const) && e.args[1].args[1] === :GROUPS
    )
    groups = Core.eval(Module(), table)
    entries = [group => entry for (group, list) in groups for entry in list]
    name(entry) = entry isa Pair ? first(entry) : entry
    listed = [name(entry) for (_, entry) in entries]

    @test [f for f in unique(listed) if count(==(f), listed) > 1] == String[]
    files = filter(f -> endswith(f, "_test.jl"), readdir(_PRELUDE_TEST_DIR))
    @test issubset(_PRELUDE_RUN_ELSEWHERE, files)
    @test sort(listed) == sort(setdiff(files, _PRELUDE_RUN_ELSEWHERE))
    unclassified = [
        name(entry) for (group, entry) in entries
            if group === :contract ? entry isa Pair : !(entry isa Pair && last(entry) in (:fixture, :private))
    ]
    @test unclassified == String[]

    # The ceiling list names files of the suite.
    slow = [strip(first(split(l, '#'))) for l in eachline(joinpath(_PRELUDE_TEST_DIR, "slow_files.txt"))]
    @test setdiff(filter(!isempty, slow), listed, ["threaded_checks.jl"]) == []
end

@testset "SnoopCompileCore belongs to the invalidation suite" begin
    @test !occursin("SnoopCompileCore", read(joinpath(_PRELUDE_PKG_DIR, "Project.toml"), String))
    packages = Set{Symbol}()
    _declared_packages!(packages, joinpath(_PRELUDE_TEST_DIR, "invalidations", "Project.toml"))
    @test :SnoopCompileCore in packages
end

include("test_times.jl")

@testset "threaded checks contribute only wall time" begin
    local_file = TestTimes.FileTime(:build, "local.jl", :private, 10, 5, 1, 2, (4, 0, 0, 0))
    child = TestTimes.FileTime(:threaded, "threaded_checks.jl", :private, 50, 1, 0, 1, (1, 0, 0, 0))
    @test split(TestTimes._row(child), '\t')[4:end] == ["50.0"; fill("N/A", 7)]
    summary = sprint(TestTimes._summary, [local_file, child], String[])
    @test occursin("1.0 min cumulative process time, 50% compiling, 20% collecting garbage", summary)
    @test occursin("50.0 | N/A | N/A | N/A | N/A |", summary)
end
