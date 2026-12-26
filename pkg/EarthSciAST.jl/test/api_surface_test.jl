# The Julia binding's public surface: every exported name exists, is of the kind
# its spelling says, and is one the API manifest sees.
#
# `scripts/gen-api-surface.py` builds that manifest (API_SPEC.md §9) by reading
# the `export` block of src/EarthSciAST.jl as text and inferring each kind from
# the spelling. This test holds both assumptions against the loaded module.

# `using Test` MUST precede the testutils include: testutils.jl uses `@test`
# at top level, so `Test` has to be in scope in `Main` already. Including it
# first only works when some earlier file in runtests.jl happened to import Test
# — running this file standalone (the documented way to verify Julia here, since
# the full test target hangs on the shared depot lock) then fails with
# `UndefVarError: @test not defined`.
using Test
using EarthSciAST

include("testutils.jl")

@testset "public API surface" begin
    # `names(M)` includes the module's own name; that is not part of the surface.
    exported = Set(String(n) for n in names(EarthSciAST) if n !== :EarthSciAST)
    @test length(exported) > 200

    # Every exported name must actually resolve: an `export` of a name nothing
    # defines is legal Julia and silently ships a broken surface.
    unresolved = sort([n for n in exported if !isdefined(EarthSciAST, Symbol(n))])
    @test isempty(unresolved)

    # The generator reads only the first `export` block, so a name exported by a
    # second one, or by a macro, would be missing from the API reference.
    source = read(joinpath(pkgdir(EarthSciAST), "src", "EarthSciAST.jl"), String)
    block = match(r"^export\b(.*?)(?=^\s*(?:\"\"\"|function |end\b))"ms, source)
    @test block !== nothing
    listed = Set(
        String(m.match) for
            m in eachmatch(r"[A-Za-z_][A-Za-z0-9_!]*", replace(block[1], r"#.*" => ""))
    )
    @test sort(collect(setdiff(exported, listed))) == String[]

    # `...Error` / `...Exception` names an exception, any other PascalCase name a
    # type, a lower-case name a function. The exceptions are KIND_OVERRIDES in
    # scripts/gen-api-surface.py; change both together.
    records = Set(["SchemaError", "StructuralError"])
    kind_mismatches = String[]
    for name in setdiff(exported, unresolved)
        value = getfield(EarthSciAST, Symbol(name))
        if isuppercase(first(name)) && uppercase(name) != name
            if endswith(name, r"Error|Exception") && !(name in records)
                (value isa Type && value <: Exception) ||
                    push!(kind_mismatches, "$name: spelled as an error, is $(typeof(value))")
            else
                (value isa Function || (value isa Type && value <: Exception)) &&
                    push!(kind_mismatches, "$name: spelled as a type, is a $value")
            end
        elseif islowercase(first(name))
            value isa Type && push!(kind_mismatches, "$name: spelled as a function, is a type")
        end
    end
    @test sort(kind_mismatches) == String[]
end
