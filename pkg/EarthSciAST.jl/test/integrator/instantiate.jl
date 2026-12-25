# Instantiate the EarthSciIntegrator test environment against THIS checkout,
# or report that the registered EarthSciIntegrator cannot accept it yet.
#
#     julia --project=pkg/EarthSciAST.jl/test/integrator pkg/EarthSciAST.jl/test/integrator/instantiate.jl
#
# Writes `integrator=true` (instantiated and precompiled) or `integrator=false`
# (skip the suite) to $GITHUB_OUTPUT when that is set.
#
# EarthSciIntegrator depends on EarthSciAST, and its compat names the minor
# versions it was released against. After a minor bump (0.20 -> 0.21) no
# registered EarthSciIntegrator accepts this checkout, and one cannot be
# registered until this EarthSciAST is: a release-ordering cycle, since the
# release that registers it is gated on this suite. So while this checkout's
# version is NOT yet registered, the resolver's refusal is a skip with a
# warning. Once it is registered, the same refusal is a real failure: release
# an EarthSciIntegrator for the new version and raise this environment's compat.
# The Rust `esm` tool leaves its integrator feature out in that window instead.
using Pkg

const PKG_DIR = normpath(joinpath(@__DIR__, "..", ".."))

function report(ok::Bool)
    out = get(ENV, "GITHUB_OUTPUT", "")
    isempty(out) || open(io -> println(io, "integrator=", ok), out, "a")
    return nothing
end

function registered_versions(uuid::Base.UUID)
    versions = VersionNumber[]
    for reg in Pkg.Registry.reachable_registries()
        entry = get(reg.pkgs, uuid, nothing)
        entry === nothing && continue
        # The registry argument arrived in Julia 1.12's Pkg.
        info = applicable(Pkg.Registry.registry_info, reg, entry) ?
            Pkg.Registry.registry_info(reg, entry) : Pkg.Registry.registry_info(entry)
        append!(versions, keys(info.version_info))
    end
    return versions
end

project = Pkg.TOML.parsefile(joinpath(PKG_DIR, "Project.toml"))
ours = VersionNumber(project["version"])

try
    Pkg.develop(path = PKG_DIR)
    Pkg.instantiate()
catch err
    err isa Pkg.Resolve.ResolverError || rethrow()
    if ours in registered_versions(Base.UUID(project["uuid"]))
        @error "EarthSciAST $ours is registered, but no registered EarthSciIntegrator accepts it. Release one that does and raise test/integrator/Project.toml's compat."
        rethrow()
    end
    showerror(stderr, err)
    println(stderr)
    println(
        "::warning::EarthSciAST $ours is not registered yet and no registered " *
            "EarthSciIntegrator accepts it; skipping the EarthSciIntegrator suite " *
            "until both are released."
    )
    report(false)
    exit(0)
end

Pkg.precompile()
report(true)
