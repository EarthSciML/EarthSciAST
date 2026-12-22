using EarthSciAST
using Test
import JSON3

include("testutils.jl")  # _op/_v/_n/_D builders + TESTUTILS_REPO_ROOT

# Does an ASTExpr tree contain a VarExpr whose name matches `target`?
function _uses_var(expr::EarthSciAST.ASTExpr, target::String)
    if expr isa EarthSciAST.VarExpr
        return expr.name == target
    elseif expr isa EarthSciAST.OpExpr
        # A template reference reads its caller through its bindings.
        expr.bindings === nothing || any(v -> _uses_var(v, target), values(expr.bindings)) &&
            return true
        return any(a -> _uses_var(a, target), expr.args)
    end
    return false
end

# Mirrors pkg/earthsci-ast-ts/src/coupling-imports.test.ts. Exercises detection,
# expansion, flatten equivalence, multiple instantiation, and every §10.11
# diagnostic code.

# A coupling-library file: roles + role-scoped edges, no models/loaders. Built
# fresh each call so per-test mutations never leak.
lib() = Dict{String, Any}(
    "esm" => "0.8.0",
    "metadata" => Dict{String, Any}("name" => "RothermelFuelCoupling"),
    "coupling_roles" => Dict{String, Any}(
        "Fuel" => Dict{String, Any}("description" => "fuel-property source"),
        "Spread" => Dict{String, Any}("description" => "Rothermel spread model"),
    ),
    "coupling" => Any[
        Dict{String, Any}(
            "type" => "variable_map", "from" => "Fuel.sigma",
            "to" => "Spread.sigma", "transform" => "param_to_var"
        ),
        Dict{String, Any}(
            "type" => "variable_map", "from" => "Fuel.w_0",
            "to" => "Spread.w0", "transform" => "param_to_var"
        ),
    ],
)

loadref(ref, base_path) = lib()

# An assembly mounting the two components the library wires. RothermelFireSpread
# carries an equation over its params so the param_to_var flatten is observable.
function assembly(coupling::Vector{CouplingEntry})
    fuel = Model(
        Dict{String, ModelVariable}(
            "sigma" => ModelVariable(ParameterVariable, default = 1.0, units = "1/m"),
            "w_0" => ModelVariable(ParameterVariable, default = 1.0, units = "kg/m^2"),
        ),
        Equation[]
    )
    spread = Model(
        Dict{String, ModelVariable}(
            "rate" => ModelVariable(UnknownVariable, default = 0.0),
            "sigma" => ModelVariable(ParameterVariable, default = 0.0, units = "1/m"),
            "w0" => ModelVariable(ParameterVariable, default = 0.0, units = "kg/m^2"),
        ),
        [Equation(_D("rate"), _op("+", _v("sigma"), _v("w0")))]
    )
    return EsmFile(
        "0.8.0", Metadata("wildfire");
        models = Dict("FuelModelLookup" => fuel, "RothermelFireSpread" => spread),
        coupling = coupling
    )
end

# One import entry, wrapped so the vector is typed `Vector{CouplingEntry}`.
imp(bind::AbstractDict; ref::String = "lib.esm") =
    CouplingEntry[CouplingImport(ref, bind)]

const BOTH = Dict("Fuel" => "FuelModelLookup", "Spread" => "RothermelFireSpread")

function errcode(f)
    try
        f()
        return "NO_ERROR"
    catch e
        e isa EarthSciAST.ExpressionTemplateError && return e.code
        e isa EarthSciAST.FlattenRefusal && return e.code
        return "NON_CODE_ERROR: $(typeof(e))"
    end
end

_sc(e) = EarthSciAST.serialize_coupling_entry(e)

@testset "coupling_imports" begin
    @testset "_is_coupling_library_doc" begin
        @test EarthSciAST._is_coupling_library_doc(lib())
        @test !EarthSciAST._is_coupling_library_doc(
            Dict{String, Any}("esm" => "0.8.0", "models" => Dict{String, Any}())
        )
        @test !EarthSciAST._is_coupling_library_doc(nothing)
    end

    @testset "expand_coupling_imports" begin
        @testset "expands an import into the library edges with roles substituted" begin
            file = assembly(imp(BOTH))
            expanded = expand_coupling_imports(file; load_ref = loadref)
            @test _sc.(expanded) == [
                Dict{String, Any}(
                    "type" => "variable_map", "from" => "FuelModelLookup.sigma",
                    "to" => "RothermelFireSpread.sigma", "transform" => "param_to_var"
                ),
                Dict{String, Any}(
                    "type" => "variable_map", "from" => "FuelModelLookup.w_0",
                    "to" => "RothermelFireSpread.w0", "transform" => "param_to_var"
                ),
            ]
        end

        @testset "leaves a file without coupling_import entries untouched" begin
            file = assembly(
                CouplingEntry[
                    CouplingVariableMap("FuelModelLookup.sigma", "RothermelFireSpread.sigma", "param_to_var"),
                ]
            )
            @test expand_coupling_imports(file) === file.coupling
        end

        @testset "supports multiple instantiation with different binds" begin
            file = assembly(
                CouplingEntry[
                    CouplingImport("lib.esm", BOTH),
                    CouplingImport("lib.esm", Dict("Fuel" => "RothermelFireSpread", "Spread" => "FuelModelLookup")),
                ]
            )
            expanded = expand_coupling_imports(file; load_ref = loadref)
            @test length(expanded) == 4
            d3 = _sc(expanded[3])
            @test d3["from"] == "RothermelFireSpread.sigma"
            @test d3["to"] == "FuelModelLookup.sigma"
        end
    end

    @testset "flatten equivalence (esm-spec §10.10.3)" begin
        imported = flatten(assembly(imp(BOTH)); load_ref = loadref)
        inline = flatten(
            assembly(
                CouplingEntry[
                    CouplingVariableMap("FuelModelLookup.sigma", "RothermelFireSpread.sigma", "param_to_var"),
                    CouplingVariableMap("FuelModelLookup.w_0", "RothermelFireSpread.w0", "param_to_var"),
                ]
            )
        )
        # Same parameters survive (the two Spread params are consumed by param_to_var).
        @test sort(collect(keys(imported.parameters))) == sort(collect(keys(inline.parameters)))
        @test !haskey(imported.parameters, "RothermelFireSpread.sigma")
        @test !haskey(imported.parameters, "RothermelFireSpread.w0")
        # Identical flattened equations.
        se(f) = [EarthSciAST.serialize_equation(e) for e in f.equations]
        @test se(imported) == se(inline)
        # The rate equation now reads the fuel params.
        rate_eq = only(imported.equations)
        @test _uses_var(rate_eq.rhs, "FuelModelLookup.sigma")
        @test _uses_var(rate_eq.rhs, "FuelModelLookup.w_0")
    end

    # esm-spec §10.10.2 (formal question Q-147): only the top-level segment of a
    # SCOPED translate endpoint or event affect `lhs` is a role site. A bare one,
    # even one spelled like a role, and `_var` are neither checked against the
    # roles nor substituted, and are no use of a role.
    @testset "bare translate endpoints and `_var` are not role sites" begin
        bare_lib = Dict{String, Any}(
            "esm" => "0.8.0",
            "metadata" => Dict{String, Any}("name" => "BareSites"),
            "coupling_roles" => Dict{String, Any}(
                "Fuel" => Dict{String, Any}("description" => "source"),
                "Spread" => Dict{String, Any}("description" => "spread model"),
                "Sink" => Dict{String, Any}("description" => "used only bare"),
            ),
            "coupling" => Any[
                Dict{String, Any}(
                    "type" => "operator_compose", "systems" => Any["Fuel", "Spread"],
                    "translate" => Dict{String, Any}(
                        "Spread" => "rate", "sigma" => "_var",
                        "Sink" => Dict{String, Any}("var" => "Spread.w0", "factor" => 2.0)
                    )
                ),
                Dict{String, Any}(
                    "type" => "event", "event_type" => "continuous", "name" => "e",
                    "conditions" => Any[Dict{String, Any}("op" => "-", "args" => Any["Fuel.sigma", 1])],
                    "affects" => Any[Dict{String, Any}("lhs" => "_var", "rhs" => 0.0)]
                ),
            ],
        )
        segs = union(EarthSciAST._collect_role_segments.(bare_lib["coupling"])...)
        @test segs == Set(["Fuel", "Spread"])
        # `Sink` occurs only as a bare key, so it is unused — not unknown, not used.
        @test errcode(
            () -> expand_coupling_imports(
                assembly(imp(merge(BOTH, Dict("Sink" => "FuelModelLookup")))); load_ref = (r, b) -> bare_lib
            )
        ) == "coupling_role_unused"
        delete!(bare_lib["coupling_roles"], "Sink")
        compose, event = _sc.(expand_coupling_imports(assembly(imp(BOTH)); load_ref = (r, b) -> bare_lib))
        @test compose["systems"] == ["FuelModelLookup", "RothermelFireSpread"]
        @test Dict(compose["translate"]) == Dict(
            "Spread" => "rate", "sigma" => "_var",
            "Sink" => Dict("var" => "RothermelFireSpread.w0", "factor" => 2.0)
        )
        @test event["affects"][1]["lhs"] == "_var"

        # The same holds inside an Expression: a bare operand spelled like a role
        # (`Fuel` in a `couple` connector expression) is not a role site.
        couple_lib = lib()
        push!(
            couple_lib["coupling"], Dict{String, Any}(
                "type" => "couple", "systems" => Any["Fuel", "Spread"],
                "connector" => Dict{String, Any}(
                    "equations" => Any[
                        Dict{String, Any}(
                            "from" => "Fuel.sigma", "to" => "Spread.rate", "transform" => "additive",
                            "expression" => Dict{String, Any}("op" => "*", "args" => Any["Fuel", "Fuel.sigma"])
                        ),
                    ]
                )
            )
        )
        @test union(EarthSciAST._collect_role_segments.(couple_lib["coupling"])...) == Set(["Fuel", "Spread"])
        couple = _sc(last(expand_coupling_imports(assembly(imp(BOTH)); load_ref = (r, b) -> couple_lib)))
        @test couple["connector"]["equations"][1]["expression"]["args"] == ["Fuel", "FuelModelLookup.sigma"]
    end

    @testset "diagnostics (esm-spec §10.11)" begin
        @test errcode(
            () -> expand_coupling_imports(
                assembly(imp(Dict("Fuel" => "FuelModelLookup"))); load_ref = loadref
            )
        ) ==
            "coupling_import_role_unbound"

        @test errcode(
            () -> expand_coupling_imports(
                assembly(
                    imp(
                        Dict(
                            "Fuel" => "FuelModelLookup", "Spread" => "RothermelFireSpread",
                            "Ghost" => "FuelModelLookup"
                        )
                    )
                ); load_ref = loadref
            )
        ) ==
            "coupling_import_unknown_role"

        @test errcode(
            () -> expand_coupling_imports(
                assembly(imp(Dict("Fuel" => "FuelModelLookup", "Spread" => "DoesNotExist"))); load_ref = loadref
            )
        ) ==
            "coupling_import_bind_not_a_component"

        @test errcode(
            () -> expand_coupling_imports(
                assembly(imp(BOTH));
                load_ref = (r, b) -> Dict{String, Any}(
                    "esm" => "0.8.0",
                    "metadata" => Dict("name" => "x"), "models" => Dict{String, Any}()
                )
            )
        ) ==
            "coupling_import_not_library"

        @test errcode(
            () -> expand_coupling_imports(
                assembly(imp(BOTH));
                load_ref = (r, b) -> merge(lib(), Dict{String, Any}("models" => Dict{String, Any}()))
            )
        ) ==
            "coupling_library_illegal_payload"

        # A declared role referenced by no edge.
        @test errcode(
            () -> expand_coupling_imports(
                assembly(
                    imp(
                        Dict(
                            "Fuel" => "FuelModelLookup", "Spread" => "RothermelFireSpread",
                            "Extra" => "FuelModelLookup"
                        )
                    )
                );
                load_ref = (r, b) -> begin
                    d = lib()
                    d["coupling_roles"]["Extra"] = Dict{String, Any}()
                    d
                end
            )
        ) == "coupling_role_unused"

        # An edge referencing an undeclared role.
        @test errcode(
            () -> expand_coupling_imports(
                assembly(imp(BOTH));
                load_ref = (r, b) -> begin
                    d = lib()
                    d["coupling"] = Any[
                        Dict{String, Any}(
                            "type" => "variable_map",
                            "from" => "Ghost.sigma", "to" => "Spread.sigma", "transform" => "param_to_var"
                        ),
                    ]
                    d
                end
            )
        ) == "coupling_edge_unknown_role"

        # A nested coupling_import inside a library (v1 forbids layering).
        @test errcode(
            () -> expand_coupling_imports(
                assembly(imp(BOTH));
                load_ref = (r, b) -> begin
                    d = lib()
                    push!(
                        d["coupling"], Dict{String, Any}(
                            "type" => "coupling_import",
                            "ref" => "other.esm", "bind" => Dict{String, Any}()
                        )
                    )
                    d
                end
            )
        ) == "coupling_library_nested_import"

        # Default loader against a non-existent file.
        @test errcode(
            () -> expand_coupling_imports(
                assembly(imp(BOTH)); base_path = mktempdir()
            )
        ) == "coupling_import_unresolved"
    end

    @testset "subsystem/template refs reject a coupling-library file" begin
        mktempdir() do dir
            clib = joinpath(dir, "clib.esm")
            write(clib, JSON3.write(lib()))

            # §4.7 subsystem ref (top-level model `{ref}`) targeting a library.
            asm = joinpath(dir, "asm.esm")
            write(
                asm, JSON3.write(
                    Dict{String, Any}(
                        "esm" => "0.8.0",
                        "metadata" => Dict{String, Any}("name" => "asm"),
                        "models" => Dict{String, Any}("Sub" => Dict{String, Any}("ref" => "clib.esm")),
                    )
                )
            )
            @test errcode(() -> EarthSciAST.load_path(asm)) == "subsystem_ref_is_coupling_library"

            # §4.7 nested subsystem ref targeting a library.
            asmn = joinpath(dir, "asmn.esm")
            write(
                asmn, JSON3.write(
                    Dict{String, Any}(
                        "esm" => "0.8.0",
                        "metadata" => Dict{String, Any}("name" => "asmn"),
                        "models" => Dict{String, Any}(
                            "Parent" => Dict{String, Any}(
                                "variables" => Dict{String, Any}("x" => Dict{String, Any}("type" => "unknown")),
                                "equations" => Any[],
                                "subsystems" => Dict{String, Any}("Sub" => Dict{String, Any}("ref" => "clib.esm")),
                            )
                        ),
                    )
                )
            )
            @test errcode(() -> EarthSciAST.load_path(asmn)) == "subsystem_ref_is_coupling_library"

            # §9.7.2 template import (component-scoped) targeting a library.
            asm2 = joinpath(dir, "asm2.esm")
            write(
                asm2, JSON3.write(
                    Dict{String, Any}(
                        "esm" => "0.8.0",
                        "metadata" => Dict{String, Any}("name" => "asm2"),
                        "models" => Dict{String, Any}(
                            "M" => Dict{String, Any}(
                                "operator_imports" => Any[Dict{String, Any}("ref" => "clib.esm")],
                                "variables" => Dict{String, Any}("x" => Dict{String, Any}("type" => "unknown")),
                                "equations" => Any[],
                            )
                        ),
                    )
                )
            )
            @test errcode(() -> EarthSciAST.load_path(asm2)) == "operator_import_is_coupling_library"
        end
    end

    @testset "coupling_import round-trips through serialize" begin
        entry = CouplingImport("lib.esm", BOTH; description = "fuel↔spread")
        d = _sc(entry)
        @test d["type"] == "coupling_import"
        @test d["ref"] == "lib.esm"
        @test d["bind"]["Fuel"] == "FuelModelLookup"
        @test d["bind"]["Spread"] == "RothermelFireSpread"
        @test d["description"] == "fuel↔spread"
        # Re-coerce yields an equivalent entry.
        back = EarthSciAST.coerce_coupling_entry(d)
        @test back isa CouplingImport
        @test back.ref == entry.ref
        @test back.bind == entry.bind
    end
end

# A relative `coupling_import` `ref` names a file relative to the importing
# document (esm-spec §10.10 -> §4.7), so `flatten` with its default `base_path`
# must find ./rothermel_fuel.esm beside assembly_import.esm from a working
# directory that holds no such file. Before the fix the import resolved against
# the working directory and threw `coupling_import_unresolved`.
@testset "coupling_import ref resolves against the importing document (§10.10 -> §4.7)" begin
    corpus = joinpath(TESTUTILS_REPO_ROOT, "tests", "coupling_libraries")
    cd(mktempdir()) do
        @test !isfile("rothermel_fuel.esm")
        imported = flatten(load_path(joinpath(corpus, "assembly_import.esm")))
        inline = flatten(load_path(joinpath(corpus, "assembly_inline.esm")))
        se(f) = [EarthSciAST.serialize_equation(e) for e in f.equations]
        @test se(imported) == se(inline)
        @test sort(collect(keys(imported.parameters))) == sort(collect(keys(inline.parameters)))
    end
    # The document's own base wins over an unrelated keyword, and the authored
    # `ref` round-trips verbatim (§10.10.3).
    file = load_path(joinpath(corpus, "assembly_import.esm"))
    @test flatten(file; base_path = joinpath("does", "not", "exist")) isa EarthSciAST.FlattenedSystem
    @test only(e for e in file.coupling if e isa CouplingImport).ref == "./rothermel_fuel.esm"
    @test occursin("\"./rothermel_fuel.esm\"", EarthSciAST.to_json(file))
    # A copy or an edit of the document keeps its base: the base is a field of
    # the document, not keyed on its `coupling` vector.
    cd(mktempdir()) do
        @test flatten(lower_enums(file)) isa EarthSciAST.FlattenedSystem
        @test flatten(EarthSciAST.expanded_file(file)) isa EarthSciAST.FlattenedSystem
        edited = remove_coupling(add_coupling(file, first(file.coupling)), length(file.coupling) + 1)
        @test flatten(edited) isa EarthSciAST.FlattenedSystem
    end
end

# The shared bare-translate pair (formal question Q-147): a library whose
# translate map has bare endpoints and a bare `_var` value imports exactly like
# its substituted form. Flatten metadata (`coupling_rules_applied`) is free text
# and not compared.
@testset "bare-translate import flattens like its inline form (§10.10.2)" begin
    corpus = joinpath(TESTUTILS_REPO_ROOT, "tests", "coupling_libraries")
    imported = flatten(load_path(joinpath(corpus, "assembly_bare_translate.esm")))
    inline = flatten(load_path(joinpath(corpus, "assembly_bare_translate_inline.esm")))
    se(f) = [EarthSciAST.serialize_equation(e) for e in f.equations]
    @test se(imported) == se(inline)
    for field in (:state_variables, :parameters, :observed_variables)
        @test collect(keys(getfield(imported, field))) == collect(keys(getfield(inline, field)))
    end
    @test imported.field_ics == inline.field_ics
    # The bare `O3 => ozone` entry did its work: Dep's ozone merged into Chem.O3.
    @test !haskey(imported.state_variables, "Dep.ozone")
end

# A document with no location of its own — built in memory, or parsed from text
# with no `base_path` — leaves `flatten`'s `base_path` in charge, and one given an
# explicit base anchors on it. All five bindings agree on this, so a caller's
# base is never silently replaced by the working directory.
@testset "an in-memory coupling_import document keeps the caller's base (§10.10 -> §4.7)" begin
    corpus = joinpath(TESTUTILS_REPO_ROOT, "tests", "coupling_libraries")
    text = read(joinpath(corpus, "assembly_import.esm"), String)
    doc = EarthSciAST._to_ordered(JSON3.read(text))
    cd(mktempdir()) do
        @test !isfile("rothermel_fuel.esm")
        # No base of its own -> the caller's `base_path` resolves the import.
        @test flatten(load_string(text); base_path = corpus) isa EarthSciAST.FlattenedSystem
        @test flatten(load_document(doc); base_path = corpus) isa EarthSciAST.FlattenedSystem
        # An explicit base of its own -> it wins, with no `base_path` at all.
        @test flatten(load_string(text; base_path = corpus)) isa EarthSciAST.FlattenedSystem
        @test flatten(load_document(doc; base_path = corpus)) isa EarthSciAST.FlattenedSystem
    end
end

# A structurally complete `bind` that points a role at a component lacking a
# referenced variable is reported by `validate` on the SOURCE document, not only
# at flatten, and the finding is re-pointed at the import entry and names the
# import, role and component (esm-spec §10.10.3).
@testset "validate reports a mis-bound coupling_import on the source document (§10.10.3)" begin
    corpus = joinpath(TESTUTILS_REPO_ROOT, "tests", "coupling_libraries")
    path = joinpath(corpus, "import_misbind_downstream.esm")
    result = EarthSciAST.validate(load_path(path))
    attributed = [
        e for e in result.structural_errors
            if e.error_type == "unresolved_scoped_ref" &&
            haskey(e.details, "coupling_import")
    ]
    @test !isempty(attributed)
    found = first(attributed)
    @test found.path == "/coupling/0"
    @test found.details["bound_component"] == "RothermelNoW0"
    @test found.details["role"] == "Spread"
    @test endswith(found.details["reference"], ".w0")
    @test !result.is_valid

    # A document with no recorded base does no file I/O, so it reports nothing
    # about the import rather than resolving the ref against the working dir.
    no_base = EarthSciAST.validate(load_string(read(path, String)))
    @test isempty(
        [
            e for e in no_base.structural_errors
                if haskey(e.details, "coupling_import")
        ]
    )
end

@testset "coupling-library refs resolve against roles, not systems" begin
    # A library's edges name ROLES, and it declares no models by definition
    # (esm-spec §10.9), so resolving them against the file's systems rejected
    # every well-formed library — including EarthSciModels' own
    # fastjx_superfast.esm and wildlandfire_behavior.esm. §10.9 replaces that
    # resolution with a check against `coupling_roles` at every §10.10.2
    # occurrence site, reported as `coupling_edge_unknown_role`.
    lib = """
    {
      "esm": "2.0.0",
      "metadata": {"name": "RoleScopedLib"},
      "coupling_roles": {
        "Source": {"description": "provides x"},
        "Sink": {"description": "consumes x"}
      },
      "coupling": [
        {"type": "variable_map", "from": "Source.x", "to": "Sink.x",
         "transform": "param_to_var"},
        {"type": "operator_compose", "systems": ["Source", "Sink"],
         "translate": {"Source.x": "Sink.x"}, "require_match": false}
      ]
    }"""
    ok = EarthSciAST.validate(load_string(lib))
    @test isempty(ok.structural_errors)

    typo = replace(lib, "\"Sink.x\"," => "\"Snik.x\",")
    bad = EarthSciAST.validate(load_string(typo))
    @test length(bad.structural_errors) == 1
    @test bad.structural_errors[1].path == "/coupling/0"
    @test bad.structural_errors[1].error_type == EarthSciAST.ERROR_CODES.COUPLING_EDGE_UNKNOWN_ROLE
    @test occursin("'Snik'", bad.structural_errors[1].message)

    # A site an endpoint-only check cannot see: `operator_compose.systems[]`.
    sys = replace(lib, "[\"Source\", \"Sink\"]" => "[\"Ghost\", \"Sink\"]")
    bad2 = EarthSciAST.validate(load_string(sys))
    @test length(bad2.structural_errors) == 1
    @test bad2.structural_errors[1].path == "/coupling/1"
    @test bad2.structural_errors[1].error_type == EarthSciAST.ERROR_CODES.COUPLING_EDGE_UNKNOWN_ROLE
    @test occursin("'Ghost'", bad2.structural_errors[1].message)
end

@testset "root coupling library refuses component payload" begin
    path = joinpath(TESTUTILS_REPO_ROOT, "tests", "coupling_libraries", "lib_declares_models.esm")
    @test errcode(() -> EarthSciAST.load_path(path)) == "coupling_library_illegal_payload"
end

# The shared corpus pins the standalone verdict too, not just an in-memory
# document.
@testset "coupling-library corpus validates standalone (§10.9)" begin
    corpus = joinpath(TESTUTILS_REPO_ROOT, "tests", "coupling_libraries")
    # `full_surface_lib.esm` exercises every §10.10.2 occurrence site, so it is
    # what proves the shared walk raises no FALSE positive off `variable_map`.
    for name in (
            "rothermel_fuel.esm", "full_surface_lib.esm", "lib_role_in_faq_body.esm",
            "lib_bare_translate.esm",
        )
        good = EarthSciAST.validate(load_string(read(joinpath(corpus, name), String)))
        @test isempty(good.structural_errors)
    end

    bad = EarthSciAST.validate(load_string(read(joinpath(corpus, "lib_unknown_role_edge.esm"), String)))
    @test length(bad.structural_errors) == 1
    @test bad.structural_errors[1].error_type == EarthSciAST.ERROR_CODES.COUPLING_EDGE_UNKNOWN_ROLE
    @test occursin("'Ghost'", bad.structural_errors[1].message)
end

@testset "root coupling library refuses unused roles" begin
    path = joinpath(TESTUTILS_REPO_ROOT, "tests", "coupling_libraries", "lib_unused_role.esm")
    result = EarthSciAST.validate(EarthSciAST.load_path(path))
    @test length(result.structural_errors) == 1
    finding = only(result.structural_errors)
    @test finding.error_type == EarthSciAST.ERROR_CODES.COUPLING_ROLE_UNUSED
    @test finding.path == "/coupling_roles/Extra"
end

# esm-spec §10.10: a `coupling_import` ref "resolves by the §4.7 reference
# formats (relative path, absolute path, URL, `${VAR}`), with the same
# per-binding capability rules as a template import" — so the §4.7 env-var
# expansion reaches this ref too, on the same three rules: only the braced form
# with a C-identifier name expands, an unset variable is left literal so the ref
# fails with the ordinary `coupling_import_unresolved`, and an expanded relative
# ref still anchors at the importing document's directory.
@testset "coupling_import ref expands \${VAR} (§10.10 -> §4.7)" begin
    corpus = joinpath(TESTUTILS_REPO_ROOT, "tests", "coupling_libraries")
    text = read(joinpath(corpus, "assembly_import.esm"), String)
    var = "ESM_JL_ENVREF_COUPLING_LIB_DIR"
    mktempdir() do dir
        doc = replace(text, "\"./rothermel_fuel.esm\"" => "\"\${$(var)}/rothermel_fuel.esm\"")
        path = joinpath(dir, "assembly.esm")
        write(path, doc)

        # Unset: the token stays literal and the ref fails unresolved, naming it.
        haskey(ENV, var) && delete!(ENV, var)
        e = try
            flatten(load_path(path))
            nothing
        catch err
            err
        end
        @test e isa EarthSciAST.ExpressionTemplateError
        @test e.code == EarthSciAST.ERROR_CODES.COUPLING_IMPORT_UNRESOLVED
        @test occursin("\${$(var)}", sprint(showerror, e))

        # A bare `$VAR` is never expanded, even with the variable set.
        ENV[var] = corpus
        try
            bare = replace(text, "\"./rothermel_fuel.esm\"" => "\"\$$(var)/rothermel_fuel.esm\"")
            barepath = joinpath(dir, "assembly_bare.esm")
            write(barepath, bare)
            @test_throws EarthSciAST.ExpressionTemplateError flatten(load_path(barepath))

            # Set: the library resolves and the import expands to the inline edges.
            se(f) = [EarthSciAST.serialize_equation(e) for e in f.equations]
            inline = flatten(load_path(joinpath(corpus, "assembly_inline.esm")))
            @test se(flatten(load_path(path))) == se(inline)
        finally
            delete!(ENV, var)
        end
    end
end

@testset "flatten keeps component templates when a coupling_import expands" begin
    # A reaction system whose rates are template references survives load with
    # its per-component template registry. Expanding a `coupling_import` rebuilds
    # the document; the registry must come along, so the imported edge flattens
    # exactly like the same edge written inline.
    fixture = joinpath(TESTUTILS_REPO_ROOT, "tests", "valid", "expression_templates_arrhenius.esm")
    f = EarthSciAST.load_path(fixture)
    @test f.component_templates !== nothing
    tlib = Dict{String, Any}(
        "esm" => "1.2.0", "metadata" => Dict{String, Any}("name" => "TempLib"),
        "coupling_roles" => Dict{String, Any}(
            "Src" => Dict{String, Any}("description" => "temperature source"),
            "Dst" => Dict{String, Any}("description" => "chemistry"),
        ),
        "coupling" => Any[
            Dict{String, Any}(
                "type" => "variable_map", "from" => "Src.T",
                "to" => "Dst.T", "transform" => "param_to_var"
            ),
        ],
    )
    env = Model(
        Dict{String, ModelVariable}(
            "T" => ModelVariable(ParameterVariable; default = 300.0, units = "K")
        ),
        Equation[]
    )
    imported = EarthSciAST.reconstruct(
        f; models = Dict("Env" => env),
        coupling = CouplingEntry[CouplingImport("lib.esm", Dict("Src" => "Env", "Dst" => "chem"))]
    )
    inline = EarthSciAST.reconstruct(
        f; models = Dict("Env" => env),
        coupling = CouplingEntry[CouplingVariableMap("Env.T", "chem.T", "param_to_var")]
    )
    se(x) = [EarthSciAST.serialize_equation(e) for e in x.equations]
    flat_imported = flatten(imported; load_ref = (ref, base) -> tlib)
    @test se(flat_imported) == se(flatten(inline))
    @test any(e -> _uses_var(e.rhs, "Env.T"), flat_imported.equations)
end

@testset "a variable_map substitution reaches events and update rules" begin
    file = assembly(
        CouplingEntry[
            CouplingVariableMap("FuelModelLookup.sigma", "RothermelFireSpread.sigma", "param_to_var"),
        ]
    )
    spread = file.models["RothermelFireSpread"]
    push!(
        spread.discrete_events,
        DiscreteEvent(
            ConditionTrigger(_op(">", _v("sigma"), _n(1.0))),
            AffectEquation[AffectEquation("rate", _v("sigma"))]
        )
    )
    spread.variables["k"] = ModelVariable(
        ParameterVariable; default = 0.0,
        update = ParameterUpdate("condition"; when = _v("rate"), expression = _v("sigma"))
    )
    flat = flatten(file)
    ev = only(flat.discrete_events)
    @test _uses_var(ev.trigger.expression, "FuelModelLookup.sigma")
    @test !_uses_var(ev.trigger.expression, "RothermelFireSpread.sigma")
    @test _uses_var(only(ev.affects).rhs, "FuelModelLookup.sigma")
    rule = only(flat.parameters["RothermelFireSpread.k"].update)
    @test _uses_var(rule.expression, "FuelModelLookup.sigma")
end

@testset "shared coupling-library manifest" begin
    corpus = joinpath(TESTUTILS_REPO_ROOT, "tests", "coupling_libraries")
    manifest = JSON3.read(read(joinpath(corpus, "expected_errors.json"), String), Dict{String, Any})
    files = filter(name -> endswith(name, ".esm"), readdir(corpus))
    @test sort(vcat(collect(keys(manifest["pass"])), collect(keys(manifest["fail"])))) == files

    for (name, case) in manifest["pass"]
        @testset "$name succeeds" begin
            file = load_path(joinpath(corpus, name))
            driver = case["driver"]
            if driver == "load"
                @test file isa EsmFile
            elseif driver == "validate"
                @test EarthSciAST.validate(file).is_valid
            elseif driver == "flatten"
                @test flatten(file) isa EarthSciAST.FlattenedSystem
            elseif driver == "expand"
                @test !isempty(expand_coupling_imports(file))
            else
                error("unknown pass driver $driver")
            end
        end
    end

    for (name, case) in manifest["fail"]
        @testset "$name returns its diagnostic" begin
            path = joinpath(corpus, name)
            driver, code = case["driver"], case["code"]
            if driver == "validateSchema"
                raw = JSON3.read(read(path, String), Dict{String, Any})
                @test code in (e.keyword for e in EarthSciAST.validate_schema(raw))
            elseif driver in ("load", "resolveSubsystemRefs")
                @test errcode(() -> load_path(path)) == code
            elseif driver in ("flatten", "flatten+validate")
                file = if case["site"] == "library"
                    harness = JSON3.read(read(joinpath(corpus, "assembly_import.esm"), String), Dict{String, Any})
                    harness["coupling"][1]["ref"] = "./" * name
                    load_document(harness; base_path = corpus)
                else
                    load_path(path)
                end
                if haskey(case, "unresolved_endpoint")
                    e = try
                        flatten(file)
                        nothing
                    catch err
                        err
                    end
                    @test e isa EarthSciAST.VariableMapUnresolvedEndpointError
                    @test e isa EarthSciAST.VariableMapUnresolvedEndpointError &&
                        e.endpoint == case["unresolved_endpoint"]
                else
                    @test errcode(() -> flatten(file)) == code
                end
                if driver == "flatten+validate"
                    result = EarthSciAST.validate_text(read(path, String); base_path = corpus)
                    @test code in (e.error_type for e in result.structural_errors)
                end
            else
                error("unknown fail driver $driver")
            end
        end
    end
end

@testset "validate reports a dangling imported translate at the import" begin
    path = joinpath(TESTUTILS_REPO_ROOT, "tests", "coupling_libraries", "import_misbind_translate.esm")
    result = EarthSciAST.validate(load_path(path))
    found = only(
        e for e in result.structural_errors
            if e.error_type == "unresolved_scoped_ref" && get(e.details, "location", nothing) == "translate"
    )
    @test !result.is_valid
    @test found.path == "/coupling/0"
    @test found.details["reference"] == "Dep.ozone"
    @test found.details["role"] == "Sink"
end

@testset "translate preflight resolves declared reaction species" begin
    doc = load_string(
        """
        {"esm": "2.6.0", "metadata": {"name": "TranslateSpecies"},
         "models": {"A": {"variables": {"x": {"type": "unknown"}, "y": {"type": "unknown"}},
                          "equations": []}},
         "reaction_systems": {"Chem": {"species": {"O": {}, "O2": {}}, "parameters": {},
           "reactions": [{"id": "R1", "rate": 1,
                          "substrates": [{"species": "O", "stoichiometry": 2}],
                          "products": [{"species": "O2", "stoichiometry": 1}]}]}},
         "coupling": [{"type": "operator_compose", "systems": ["A", "Chem"],
                       "translate": {"x": "O", "y": "Chem.O2"}}]}
        """
    )
    @test EarthSciAST._refuse_unresolved_translate_endpoints(doc) === nothing
    doc.coupling[1].translate["y"] = "missing"
    @test_throws EarthSciAST.FlattenRefusal EarthSciAST._refuse_unresolved_translate_endpoints(doc)
end

@testset "import diagnostic uses the deepest bound component and sorted roles" begin
    roles = EarthSciAST._binding_roles_by_component(
        Dict("Root" => "Grid", "Sink" => "Grid.α", "Alias" => "Grid.α")
    )
    @test EarthSciAST._bound_component_for(roles, "Grid.α.missing") == ("Grid.α", "Alias, Sink")
    @test EarthSciAST._bound_component_for(roles, "Grid.α") == ("Grid.α", "Alias, Sink")
    @test EarthSciAST._bound_component_for(roles, "Grid.α2.missing") == ("Grid", "Root")
    @test EarthSciAST._bound_component_for(roles, "Other.child.missing") == ("Other", "")
end
