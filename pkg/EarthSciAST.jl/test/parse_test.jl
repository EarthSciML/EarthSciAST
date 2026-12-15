using Test
using EarthSciAST
using JSON3

@testset "JSON Parse and Serialize Tests" begin

    @testset "Expression Parsing" begin
        # Test NumExpr (number)
        expr1 = EarthSciAST.expression_from_json(3.14)
        @test expr1 isa NumExpr
        @test expr1.value == 3.14

        # Test VarExpr (string)
        expr2 = EarthSciAST.expression_from_json("x")
        @test expr2 isa VarExpr
        @test expr2.name == "x"

        # Test OpExpr (object with 'op'). Use a NON-integral float literal:
        # `expression_from_json` applies CONFORMANCE_SPEC §5.5.3.1 rule 1, so an
        # integral-valued float (`1.0`) narrows to an IntExpr; a genuinely
        # fractional float stays a NumExpr.
        op_data = Dict("op" => "+", "args" => [1.5, "x"])
        expr3 = EarthSciAST.expression_from_json(op_data)
        @test expr3 isa OpExpr
        @test expr3.op == "+"
        @test length(expr3.args) == 2
        @test expr3.args[1] isa NumExpr
        @test expr3.args[2] isa VarExpr
        @test expr3.wrt === nothing
        @test expr3.dim === nothing

        # §5.5.3.1 rule 1: an integral-valued float literal is an integer
        # literal, regardless of source spelling. This makes an integer ratio
        # `{op:"/",args:[1,N]}` inside a `faq` `expr` body byte-stable
        # across bindings even when JSON3's context-dependent number inference
        # materialises a bare integer token as Float64 (aggregate int-division
        # cross-binding canonical-form fix).
        @test EarthSciAST.expression_from_json(1.0) isa IntExpr
        @test EarthSciAST.expression_from_json(8.0) == IntExpr(8)
        @test EarthSciAST.expression_from_json(-0.0) === NumExpr(-0.0)
        int_ratio = EarthSciAST.expression_from_json(
            Dict("op" => "/", "args" => [1.0, 8.0])
        )
        @test int_ratio.args[1] isa IntExpr
        @test int_ratio.args[2] isa IntExpr
        @test EarthSciAST.expression_from_json(2.5) isa NumExpr

        # Test OpExpr with optional parameters
        op_data_wrt = Dict("op" => "D", "args" => ["x"], "wrt" => "t")
        expr4 = EarthSciAST.expression_from_json(op_data_wrt)
        @test expr4 isa OpExpr
        @test expr4.op == "D"
        @test expr4.wrt == "t"
        @test expr4.dim === nothing
    end

    @testset "Loading preserves signed zero in a fold" begin
        raw = EarthSciAST._read_json_document(
            """{"note": "ignore \\\"-0.0\\\" and -1e-500", "numbers": [-0.0, 9007199254740993],
            "mixed": [-0.399912, -0, {"zero": -0.0, "bound": 2}]}"""
        )
        @test raw["note"] == "ignore \"-0.0\" and -1e-500"
        @test raw["numbers"][1] === -0.0
        @test raw["numbers"][2] === Int64(9007199254740993)
        @test raw["mixed"][1] === -0.399912
        @test raw["mixed"][2] === Int64(0)
        @test raw["mixed"][3]["zero"] === -0.0
        @test raw["mixed"][3]["bound"] === Int64(2)
        @test EarthSciAST._parse_json_text("""{"numbers": [-0.399912, -0.000001, -1e-100]}""") isa JSON3.Object
        for zero_token in ("-0.0", "-0e0", "-1e-500", "-0.0001e-320", "-0.$("0"^323)1")
            doc = EarthSciAST.load_string(
                """
                {
                  "esm": "2.6.0",
                  "metadata": {"name": "signed_zero"},
                  "models": {"M": {
                    "variables": {"angle": {"type": "unknown"}},
                    "equations": [{"lhs": "angle", "rhs": {"op": "atan2", "args": [
                      {"op": "+", "args": [$zero_token]}, -1
                    ]}}]
                  }}
                }
                """
            )
            rhs = only(doc.models["M"].equations).rhs
            @test EarthSciAST.evaluate_expr(rhs, Dict{String, Float64}()) === -Float64(pi)
        end
    end

    @testset "Loading signed zero ignores a matching filename" begin
        mktempdir() do dir
            write(joinpath(dir, "-0.0"), "1")
            cd(dir) do
                raw = EarthSciAST._read_json_document("""{"value": -0.0}""")
                @test raw["value"] === -0.0
            end
        end
    end

    @testset "Loading accepts integer negative zero in a declaration" begin
        doc = EarthSciAST.load_string(
            """
            {
              "esm": "2.6.0",
              "metadata": {"name": "integer_zero"},
              "metaparameters": {"k": {"type": "integer", "default": -0}},
              "models": {"M": {
                "variables": {"x": {"type": "unknown"}},
                "equations": [{"lhs": "x", "rhs": 0}]
              }}
            }
            """
        )
        @test doc.metaparameters["k"]["default"] === Int64(0)
    end

    @testset "ModelVariableType Parsing" begin
        # The two wire spellings esm 1.0.0 declares, and nothing else.
        @test EarthSciAST.coerce_model_variable_type("unknown") == UnknownVariable
        @test EarthSciAST.coerce_model_variable_type("parameter") == ParameterVariable

        # The CamelCase Julia member names stay parse-only aliases.
        @test EarthSciAST.coerce_model_variable_type("UnknownVariable") == UnknownVariable
        @test EarthSciAST.coerce_model_variable_type("ParameterVariable") == ParameterVariable

        # The 0.x spellings are NOT aliases: 1.0.0 is a clean break, so a
        # document declaring one is rejected rather than reinterpreted.
        for legacy in ("state", "observed", "brownian", "discrete")
            @test_throws EarthSciAST.ParseError EarthSciAST.coerce_model_variable_type(legacy)
        end
    end

    @testset "Simple ESM File Loading" begin
        # Create a minimal ESM file
        test_json = """
        {
          "esm": "0.1.0",
          "metadata": {
            "name": "test_model",
            "description": "Test model",
            "authors": ["Test Author"]
          },
          "models": {
            "simple": {
              "variables": {
                "x": {
                  "type": "unknown",
                  "default": 1.0,
                  "description": "State variable x"
                }
              },
              "equations": [
                {
                  "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
                  "rhs": {"op": "*", "args": [-0.1, "x"]}
                }
              ]
            }
          }
        }
        """

        # Write to temp file
        temp_file = tempname() * ".json"
        write(temp_file, test_json)

        try
            # Test loading
            esm_file = load_path(temp_file)

            @test esm_file.esm == "0.1.0"
            @test esm_file.metadata.name == "test_model"
            @test esm_file.metadata.description == "Test model"
            @test esm_file.metadata.authors == ["Test Author"]

            @test esm_file.models !== nothing
            @test haskey(esm_file.models, "simple")

            model = esm_file.models["simple"]
            @test haskey(model.variables, "x")

            var_x = model.variables["x"]
            @test var_x.type == UnknownVariable
            @test var_x.default == 1.0
            @test var_x.description == "State variable x"

            @test length(model.equations) == 1
            eq = model.equations[1]
            @test eq.lhs isa OpExpr
            @test eq.lhs.op == "D"
            @test eq.lhs.wrt == "t"
            @test eq.rhs isa OpExpr
            @test eq.rhs.op == "*"

        finally
            # Clean up
            if isfile(temp_file)
                rm(temp_file)
            end
        end
    end

    @testset "Round-trip Serialization" begin
        # Create test data
        metadata = Metadata("test_roundtrip", authors = ["Author 1", "Author 2"])

        variables = Dict("x" => ModelVariable(UnknownVariable, default = 1.0))

        lhs = OpExpr("D", Vector{EarthSciAST.ASTExpr}([VarExpr("x")]), wrt = "t")
        rhs = OpExpr("*", Vector{EarthSciAST.ASTExpr}([NumExpr(-0.1), VarExpr("x")]))
        equations = [Equation(lhs, rhs)]

        model = Model(variables, equations)
        models = Dict("test_model" => model)

        original_file = EsmFile("0.1.0", metadata, models = models)

        # Test round-trip
        temp_file = tempname() * ".json"

        try
            # Save
            write_path(original_file, temp_file)
            @test isfile(temp_file)

            # Load
            loaded_file = load_path(temp_file)

            # Check basic properties
            @test loaded_file.esm == original_file.esm
            @test loaded_file.metadata.name == original_file.metadata.name
            @test loaded_file.metadata.authors == original_file.metadata.authors

            # Check models
            @test loaded_file.models !== nothing
            @test haskey(loaded_file.models, "test_model")

            loaded_model = loaded_file.models["test_model"]
            @test haskey(loaded_model.variables, "x")
            @test loaded_model.variables["x"].type == UnknownVariable
            @test loaded_model.variables["x"].default == 1.0

            @test length(loaded_model.equations) == 1
            loaded_eq = loaded_model.equations[1]
            @test loaded_eq.lhs isa OpExpr
            @test loaded_eq.lhs.op == "D"
            @test loaded_eq.rhs isa OpExpr
            @test loaded_eq.rhs.op == "*"

        finally
            if isfile(temp_file)
                rm(temp_file)
            end
        end
    end

    @testset "IO Stream Interface" begin
        # Test with IO streams
        test_json = """
        {
          "esm": "0.1.0",
          "metadata": {
            "name": "stream_test",
            "authors": ["Stream Author"]
          },
          "models": {
            "stream_model": {
              "variables": {
                "y": {
                  "type": "parameter",
                  "default": 2.5
                }
              },
              "equations": []
            }
          }
        }
        """

        # Test loading from IOBuffer
        input_buffer = IOBuffer(test_json)
        esm_file = load_string(input_buffer)

        @test esm_file.metadata.name == "stream_test"
        @test haskey(esm_file.models, "stream_model")
        @test esm_file.models["stream_model"].variables["y"].type == ParameterVariable
        @test esm_file.models["stream_model"].variables["y"].default == 2.5

        # Test saving to IOBuffer
        output_buffer = IOBuffer()
        write(output_buffer, to_json(esm_file))

        # Parse the output to verify
        output_json = String(take!(output_buffer))
        parsed_output = JSON3.read(output_json)

        @test parsed_output.metadata.name == "stream_test"
        @test parsed_output.models.stream_model.variables.y.type == "parameter"
        @test parsed_output.models.stream_model.variables.y.default == 2.5
    end

    @testset "Error Handling" begin
        # Test invalid JSON
        @test_throws ParseError load_string(IOBuffer("invalid json"))

        # Test missing required fields
        invalid_esm = """{"esm": "0.1.0"}"""  # Missing metadata
        @test_throws SchemaValidationError load_string(IOBuffer(invalid_esm))

        # The schema-validation diagnostic uses REAL newlines (a regression
        # once emitted literal backslash-n characters).
        err = try
            load_string(IOBuffer(invalid_esm))
            nothing
        catch e
            e
        end
        @test err isa SchemaValidationError
        @test occursin('\n', err.message)
        @test !occursin("\\n", err.message)

        # Test invalid expression format
        @test_throws ParseError EarthSciAST.expression_from_json(Dict("invalid" => "data"))
    end

    @testset "Model event arrays (discrete_events / continuous_events)" begin
        model_json = """
        {
          "variables": {
            "x": { "type": "unknown", "default": 1.0 },
            "thresh": { "type": "parameter", "default": 0.5 }
          },
          "equations": [
            { "lhs": {"op": "D", "args": ["x"], "wrt": "t"},
              "rhs": {"op": "*", "args": [-0.1, "x"]} }
          ],
          "continuous_events": [
            { "conditions": [ {"op": "-", "args": ["x", "thresh"]} ],
              "affects": [ {"lhs": "x", "rhs": 1.5} ] }
          ],
          "discrete_events": [
            { "trigger": {"type": "periodic", "interval": 10.5},
              "affects": [ {"lhs": "x", "rhs": 0.25} ] }
          ]
        }
        """
        model = EarthSciAST.coerce_model(JSON3.read(model_json))
        @test model isa Model
        @test length(model.continuous_events) == 1
        @test length(model.discrete_events) == 1
        cev = model.continuous_events[1]
        @test cev.conditions[1] isa OpExpr
        @test cev.affects[1].lhs == "x"
        dev = model.discrete_events[1]
        @test dev.trigger isa PeriodicTrigger
        @test dev.trigger.period == 10.5
        @test dev.affects[1].lhs == "x"

        # The same events also parse when handed native Dicts (the second
        # dict-like carrier coercion can see).
        model2 = EarthSciAST.coerce_model(
            JSON3.read(JSON3.write(JSON3.read(model_json)))
        )
        @test length(model2.discrete_events) == 1
        @test length(model2.continuous_events) == 1
    end

    @testset "is_valid_identifier is Unicode-safe" begin
        @test is_valid_identifier("αβγ")        # leading multi-byte letter
        @test is_valid_identifier("θ_1")
        @test is_valid_identifier("_x")
        @test !is_valid_identifier("1abc")
        @test !is_valid_identifier("α-β")
        @test !is_valid_identifier("")
        # A multi-byte first character must not throw StringIndexError (no
        # byte-indexed `name[2:end]`).
        @test validate_reference_syntax("αmodel.β")
    end

    @testset "coerce_esm_file accepts a plain native Dict document" begin
        doc = Dict{String, Any}(
            "esm" => "0.8.0",
            "metadata" => Dict{String, Any}("name" => "native_dict_doc"),
            "models" => Dict{String, Any}(
                "M" => Dict{String, Any}(
                    "variables" => Dict{String, Any}(
                        "x" => Dict{String, Any}("type" => "unknown", "default" => 2.5),
                        "k" => Dict{String, Any}("type" => "parameter", "default" => 0.1),
                    ),
                    "equations" => Any[
                        Dict{String, Any}(
                            "lhs" => Dict{String, Any}("op" => "D", "args" => Any["x"], "wrt" => "t"),
                            "rhs" => Dict{String, Any}("op" => "*", "args" => Any["k", "x"]),
                        ),
                    ],
                ),
            ),
        )
        file = EarthSciAST.coerce_esm_file(doc)
        @test file isa EsmFile
        @test file.esm == "0.8.0"
        @test file.metadata.name == "native_dict_doc"
        @test haskey(file.models, "M")
        m = file.models["M"]
        @test m.variables["x"].default == 2.5
        @test m.equations[1].lhs isa OpExpr
        @test m.equations[1].lhs.op == "D"
        @test m.equations[1].rhs.args[1] == VarExpr("k")

        # Missing required fields surface as ParseError, not property errors.
        @test_throws ParseError EarthSciAST.coerce_esm_file(
            Dict{String, Any}("metadata" => Dict{String, Any}("name" => "x"))
        )
        @test_throws ParseError EarthSciAST.coerce_esm_file(
            Dict{String, Any}("esm" => "0.8.0")
        )
    end

    # `load_path(::AbstractDict)` — a document held in memory is the SAME document a
    # `.esm` file holds, so it runs the identical pipeline (`_load_document`):
    # schema validation and `{ref}` resolution, neither of which `coerce_esm_file`
    # does. That distinction is load-bearing: `flatten` SILENTLY SKIPS an
    # unresolved `SubsystemRef` (`_collect_model!`), so a merely-coerced document
    # with a `{ref}` would flatten to a system missing that whole subsystem.
    @testset "load_path(::AbstractDict) matches load_path(::String) on the same document" begin
        leaf = Dict{String, Any}(
            "esm" => "0.8.0", "metadata" => Dict{String, Any}("name" => "leaf"),
            "models" => Dict{String, Any}(
                "Inner" => Dict{String, Any}(
                    "variables" => Dict{String, Any}(
                        "x" => Dict{String, Any}("type" => "unknown", "default" => 1.0)
                    ),
                    "equations" => Any[
                        Dict{String, Any}(
                            "lhs" => Dict{String, Any}("op" => "D", "args" => Any["x"], "wrt" => "t"),
                            "rhs" => 1.0
                        ),
                    ]
                )
            )
        )
        parent = Dict{String, Any}(
            "esm" => "0.8.0", "metadata" => Dict{String, Any}("name" => "parent"),
            "models" => Dict{String, Any}(
                "Ref" => Dict{String, Any}("ref" => "leaf.esm")
            )
        )

        mktempdir() do dir
            write(joinpath(dir, "leaf.esm"), JSON3.write(leaf))
            ppath = joinpath(dir, "parent.esm")
            write(ppath, JSON3.write(parent))

            from_path = EarthSciAST.load_path(ppath)
            from_dict = EarthSciAST.load_document(parent; base_path = dir)

            # The `{ref}` resolved in BOTH: the leaf's model came through.
            for f in (from_path, from_dict)
                @test haskey(f.models, "Ref")
                @test f.models["Ref"] isa Model
                @test haskey(f.models["Ref"].variables, "x")
            end
            # ...and both flatten to the same system — the ref-skip would leave it empty.
            @test Set(keys(EarthSciAST.flatten(from_dict).state_variables)) ==
                Set(keys(EarthSciAST.flatten(from_path).state_variables))
            @test !isempty(EarthSciAST.flatten(from_dict).state_variables)
        end

        # Unlike `coerce_esm_file`, `load` schema-validates.
        bad = Dict{String, Any}(
            "esm" => "0.8.0", "metadata" => Dict{String, Any}("name" => "bad"),
            "models" => Dict{String, Any}(
                "M" => Dict{String, Any}(
                    "variables" => Dict{String, Any}("y" => Dict{String, Any}("type" => "nope")),
                    "equations" => Any[]
                )
            )
        )
        @test_throws EarthSciAST.SchemaValidationError EarthSciAST.load_document(bad)
    end

    @testset "v0.5.0 inline multi-series y (plots.y array form)" begin
        esm_json = """
        {
          "esm": "0.5.0",
          "metadata": { "name": "multi_y_test" },
          "models": {
            "AB": {
              "variables": {
                "A": { "type": "unknown", "default": 1.0 },
                "B": { "type": "unknown", "default": 0.0 }
              },
              "equations": [
                { "lhs": { "op": "D", "args": ["A"], "wrt": "t" }, "rhs": { "op": "*", "args": [-0.1, "A"] } },
                { "lhs": { "op": "D", "args": ["B"], "wrt": "t" }, "rhs": { "op": "*", "args": [0.1, "A"] } }
              ],
              "analyses": [
                {
                  "id": "ab_trace",
                  "time_span": { "start": 0.0, "end": 10.0 },
                  "plots": [
                    {
                      "id": "ab_multi",
                      "type": "line",
                      "x": { "variable": "t" },
                      "y": [
                        { "variable": "A", "label": "Species A" },
                        { "variable": "B", "label": "Species B" }
                      ]
                    }
                  ]
                }
              ]
            }
          }
        }
        """
        # Schema validation must accept array-form y (v0.5.0 widening).
        esm = load_string(IOBuffer(esm_json))
        @test esm isa EarthSciAST.EsmFile
        @test esm.esm == "0.5.0"
    end

    @testset "v0.8.0 variable_map expression transform (esm-spec §10.4)" begin
        esm_json = """
        {
          "esm": "0.8.0",
          "metadata": { "name": "vm_expr_transform_test" },
          "models": {
            "Src": {
              "variables": {
                "F": { "type": "unknown", "units": "1" }
              },
              "equations": [
                { "lhs": "F", "rhs": 4.0 }
              ]
            },
            "Sink": {
              "variables": {
                "u": { "type": "unknown", "default": 0.0 },
                "offset": { "type": "parameter", "default": 1.5, "units": "1" },
                "F_in": { "type": "parameter", "units": "1" }
              },
              "equations": [
                { "lhs": { "op": "D", "args": ["u"], "wrt": "t" }, "rhs": "F_in" }
              ]
            }
          },
          "coupling": [
            {
              "type": "variable_map",
              "from": "Src.F",
              "to": "Sink.F_in",
              "transform": { "op": "+", "args": [ { "op": "*", "args": [2.0, "Src.F"] }, "Sink.offset" ] }
            }
          ]
        }
        """
        # Schema validation must accept the object-form transform (0.8.0 widening).
        esm = load_string(IOBuffer(esm_json))
        @test esm isa EarthSciAST.EsmFile
        entry = esm.coupling[1]
        @test entry isa CouplingVariableMap
        @test entry.transform isa EarthSciAST.ASTExpr
        tr = entry.transform::EarthSciAST.OpExpr
        @test tr.op == "+"

        # Round-trip: the expression transform re-serializes losslessly.
        buf = IOBuffer()
        write(buf, to_json(esm))
        reparsed = JSON3.read(String(take!(buf)))
        rt = reparsed.coupling[1].transform
        @test rt.op == "+"
        @test rt.args[1].op == "*"
        @test rt.args[1].args[2] == "Src.F"
        @test rt.args[2] == "Sink.offset"

        # factor + expression transform is rejected.
        bad = replace(
            esm_json,
            "\"transform\": { \"op\": \"+\"" =>
                "\"factor\": 2.0, \"transform\": { \"op\": \"+\""
        )
        @test_throws Exception load_string(IOBuffer(bad))
    end

    @testset "Integer ratio inside aggregate stays integer (§5.5.3.1)" begin
        # Regression guard for the aggregate int-division cross-binding divergence
        # (CONFORMANCE_SPEC §5.5.3.1 rule 1). JSON3's context-dependent structural
        # number inference materialises a bare integer token (`1`, `8`) as Float64
        # when an integer ratio `{op:/,args:[1,N]}` is authored inside an
        # `faq` `expr` body that is a sibling of a non-integral float (here
        # `cos(pi * ...)`), so the same ratio would round-trip as `1.0/8.0` in
        # Julia but `1/8` in the other four bindings — a byte divergence the AST
        # rule-1 narrowing at the parse boundary removes.
        doc = """
        {
          "esm": "2.0.0",
          "metadata": { "name": "agg_int_ratio_regression" },
          "index_sets": { "x": { "kind": "interval", "size": 8 } },
          "models": { "M": {
            "variables": {
              "u": { "type": "unknown", "shape": ["x"] },
              "dx": { "type": "unknown", "units": "1" }
            },
            "equations": [
              { "lhs": "dx", "rhs": { "op": "/", "args": [1, 8] } },
              { "lhs": { "op": "faq", "output_idx": ["i"], "args": [],
                         "ranges": { "i": { "from": "x" } },
                         "expr": { "op": "D", "args": [ { "op": "index", "args": ["u","i"] } ], "wrt": "t" } },
                "rhs": { "op": "faq", "output_idx": ["i"], "args": [],
                         "ranges": { "i": { "from": "x" } },
                         "expr": { "op": "cos", "args": [ { "op": "*", "args": [ 3.141592653589793,
                                     { "op": "*", "args": [ { "op": "-", "args": ["i", 0.5] },
                                                            { "op": "/", "args": [1, 8] } ] } ] } ] } } }
            ]
          } }
        }
        """
        # The raw JSON3 lazy reader corrupts the integer tokens for this shape:
        # this asserts the fixture actually exercises the bug being guarded (the
        # `1/8` INSIDE the aggregate widens to `1.0/8.0`, while the standalone
        # `dx = 1/8` outside the aggregate stays integer).
        raw = JSON3.write(JSON3.read(doc))
        @test occursin("[1.0,8.0]", raw)          # JSON3 widened the in-aggregate ratio
        @test occursin("[1,8]", raw)              # the standalone dx=1/8 stayed integer

        # `load` narrows integral floats at the AST-literal boundary, so every
        # integer ratio — inside the aggregate AND the standalone `dx` — is an
        # IntExpr and re-serializes as a bare integer.
        file = load_string(IOBuffer(doc))
        s = JSON3.write(EarthSciAST.serialize_esm_file(file))
        @test occursin("[1,8]", s)                 # ratios preserved as integers
        @test !occursin("[1.0,8.0]", s)            # NO float promotion survives
        @test !occursin("1.0,8.0", s)

        # Every `/` node's operands are IntExpr, and it evaluates as TRUE division.
        # `dx` is an OBSERVED unknown, so its body is reached through its
        # defining equation (esm-spec §6.3.1), not off the declaration.
        u_rate_dx = observed_definition(file.models["M"], "dx")
        @test u_rate_dx.args[1] isa IntExpr
        @test u_rate_dx.args[2] isa IntExpr
        @test EarthSciAST.evaluate_expr(u_rate_dx, Dict{String, Float64}()) == 0.125
    end

end
