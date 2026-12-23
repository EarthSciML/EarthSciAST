"""
Tests for graph analysis functionality (src/graph.jl):
component-level and expression-level graphs
and Mermaid/DOT/JSON export sanitization.
"""

using Test
using EarthSciAST
using JSON3

const ESSG = EarthSciAST

_graph_model() = Model(
    Dict(
        "x" => ModelVariable(UnknownVariable, default = 1.0),
        "k" => ModelVariable(ParameterVariable, default = 0.5),
    ),
    [
        Equation(
            OpExpr("D", ESSG.ASTExpr[VarExpr("x")], wrt = "t"),
            OpExpr("*", ESSG.ASTExpr[VarExpr("k"), VarExpr("x")]),
        ),
    ],
)

_graph_rsys() = ReactionSystem(
    [Species("NO2"), Species("O3")],
    [
        Reaction(
            "r1",
            [ESSG.StoichiometryEntry("NO2", 1)],
            [ESSG.StoichiometryEntry("O3", 1)],
            VarExpr("kr")
        ),
    ],
)

@testset "Graph analysis" begin
    metadata = Metadata("graph-test")

    @testset "expression_graph handles model-only files" begin
        # reaction_systems === nothing must not throw
        file = EsmFile("0.1.0", metadata, models = Dict("M" => _graph_model()))
        g = expression_graph(file)
        @test any(n -> n.name == "M.x", g.nodes)
        @test any(n -> n.name == "M.k", g.nodes)
    end

    @testset "expression_graph handles reaction-only files" begin
        # models === nothing must not throw
        file = EsmFile("0.1.0", metadata, reaction_systems = Dict("R" => _graph_rsys()))
        g = expression_graph(file)
        @test any(n -> n.name == "R.NO2", g.nodes)
        @test any(n -> n.name == "R.O3", g.nodes)
    end

    @testset "variable_map coupling edge description interpolates" begin
        file = EsmFile(
            "0.1.0", metadata,
            models = Dict("M" => _graph_model(), "N" => _graph_model()),
            coupling = CouplingEntry[CouplingVariableMap("M.x", "N.x", "identity")]
        )
        g = component_graph(file)
        @test length(g.edges) == 1
        desc = g.edges[1].data.description
        @test desc == "Variable mapping: M.x -> N.x"
        @test !occursin("\$(coupling.from)", desc)
    end

    @testset "to_mermaid sanitizes dotted ids and quotes labels" begin
        file = EsmFile(
            "0.1.0", metadata,
            models = Dict("M" => _graph_model()),
            reaction_systems = Dict("R" => _graph_rsys())
        )
        g = expression_graph(file)  # node names are scoped: "M.x", "R.NO2", ...
        mmd = to_mermaid(g)
        # ids: dots replaced with underscores; labels: original names, quoted
        @test occursin("M_x((\"M.x\"))", mmd)
        @test occursin("M_k[\"M.k\"]", mmd)
        # edges carry a quoted relationship label: `M_k -->|"additive"| M_x`
        @test occursin(r"M_k -->\|\"\w+\"\| M_x", mmd)
        # node ids (the token before the shape bracket) never contain dots
        for line in split(mmd, "\n")[2:end]  # skip "graph TD"
            occursin(r"[\[({]", line) || continue  # edge lines have no shape
            id_part = split(strip(line), r"[\[({]")[1]
            @test !occursin(".", id_part)
        end
    end

    @testset "to_dot escapes quotes in ids and labels" begin
        @test ESSG._dot_escape("a\"b") == "a\\\"b"
        @test ESSG._dot_escape("a\\b") == "a\\\\b"
        @test ESSG._mermaid_id("model.x") == "model_x"
        @test ESSG._mermaid_label("say \"hi\"") == "say #quot;hi#quot;"

        file = EsmFile("0.1.0", metadata, models = Dict("M" => _graph_model()))
        dot = to_dot(expression_graph(file))
        @test startswith(dot, "digraph ExpressionGraph {")
        @test occursin("\"M.x\"", dot)
    end

    # API_SPEC.md §8 item 8: the canonical graph-rendering trio is
    # `to_dot` / `to_mermaid` / `to_json_graph`. `to_json` is the DOCUMENT
    # serializer (§8 item 2); its `Graph` methods stay one minor as an alias
    # and must render byte-identical output.
    @testset "to_json_graph dispatches per graph type" begin
        file = EsmFile(
            "0.1.0", metadata,
            models = Dict("M" => _graph_model()),
            coupling = CouplingEntry[CouplingOperatorCompose(["M", "M"])]
        )
        cg = component_graph(file)
        eg = expression_graph(file)

        cg_json = to_json_graph(cg)
        @test occursin("\"nodes\"", cg_json)
        @test occursin("\"adjacency\"", cg_json)
        eg_json = to_json_graph(eg)
        @test occursin("\"kind\"", eg_json)

        # The deprecated alias is byte-identical, not merely equivalent.
        @test to_json(cg) == cg_json
        @test to_json(eg) == eg_json

        # `to_json` still means the DOCUMENT serializer for an EsmFile.
        @test occursin("\"esm\"", to_json(file))
    end

    @testset "component_graph handles reaction-only files" begin
        file = EsmFile("0.1.0", metadata, reaction_systems = Dict("R" => _graph_rsys()))
        g = component_graph(file)
        @test length(g.nodes) == 1
        @test g.nodes[1].type == "reaction_system"
        @test g.nodes[1].metadata["species_count"] == 2
    end

    @testset "expression_graph reads through surviving template references (§9.6.4)" begin
        # A target-free `apply_expression_template` reference survives load; its
        # BODY's free `k` is a real dependency of `y`, which the graph reads
        # through the reference without expanding it (the authored `bindings`
        # alone reach just `z`).
        doc = Dict{String, Any}(
            "esm" => "0.9.0",
            "metadata" => Dict{String, Any}("name" => "graph_tpl"),
            "models" => Dict{String, Any}(
                "M" => Dict{String, Any}(
                    "operators" => Dict{String, Any}(
                        "scale" => Dict{String, Any}(
                            "params" => Any["x"],
                            "body" => Dict{String, Any}("op" => "*", "args" => Any["k", "x"])
                        )
                    ),
                    "variables" => Dict{String, Any}(
                        "k" => Dict{String, Any}("type" => "parameter", "default" => 0.5),
                        "y" => Dict{String, Any}("type" => "unknown", "default" => 1.0),
                        "z" => Dict{String, Any}("type" => "unknown", "default" => 2.0)
                    ),
                    "equations" => Any[
                        Dict{String, Any}(
                            "lhs" => Dict{String, Any}("op" => "D", "args" => Any["y"], "wrt" => "t"),
                            "rhs" => Dict{String, Any}(
                                "op" => "apply_operator",
                                "args" => Any[], "name" => "scale",
                                "bindings" => Dict{String, Any}("x" => "z")
                            )
                        ),
                        Dict{String, Any}(
                            "lhs" => Dict{String, Any}("op" => "D", "args" => Any["z"], "wrt" => "t"),
                            "rhs" => Dict{String, Any}("op" => "-", "args" => Any["z"])
                        ),
                    ]
                )
            )
        )
        file = ESSG.load_string(IOBuffer(JSON3.write(doc)))
        @test file.component_templates !== nothing       # the reference survived load
        g = expression_graph(file)
        pair(e) = Set([e.source.name, e.target.name])
        @test any(e -> pair(e) == Set(["M.k", "M.y"]), g.edges)  # body free var edge
        @test any(e -> pair(e) == Set(["M.z", "M.y"]), g.edges)  # binding edge
        # The graph worked on a copy: the caller's file still carries the refs.
        @test file.component_templates !== nothing
    end

    # The loop of a left-hand `faq` hides a declared `k` on the right-hand side
    # (esm-spec §4.3): no dependency, no unit and no substitution reaches it.
    @testset "a left-hand loop symbol is not the declared variable" begin
        file = ESSG.load_path(
            joinpath(
                @__DIR__, "..", "..", "..", "tests", "conformance",
                "array_expression_forms", "fixtures", "left_hand_loop_symbols.esm"
            )
        )
        g = expression_graph(file)
        @test [e.target.name for e in g.edges if e.source.name == "M.k"] == ["M.outside"]
        result = validate(file)
        @test result.is_valid
        @test isempty(result.unit_warnings)

        model = file.models["M"]
        after = substitute_in_equations(model, Dict("k" => IntExpr(5))).equations
        @test all(isequal(a.rhs, b.rhs) for (a, b) in zip(after[1:(end - 1)], model.equations[1:(end - 1)]))
        @test isequal(last(after).rhs.args, ASTExpr[IntExpr(3), IntExpr(5)])
    end
end
