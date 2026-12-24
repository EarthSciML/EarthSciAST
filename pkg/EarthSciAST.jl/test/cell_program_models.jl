_cp_ix(@nospecialize(v), @nospecialize(subs...)) = Dict{String, Any}("op" => "index", "args" => Any[v, subs...])
_cp_faq(@nospecialize(out), @nospecialize(ranges), @nospecialize(expr)) = Dict{String, Any}(
    "op" => "faq", "args" => Any[], "output_idx" => Any[out...], "ranges" => ranges,
    "expr" => expr
)
_cp_deq(var, @nospecialize(out), @nospecialize(ranges), @nospecialize(rhs)) = Dict{String, Any}(
    "lhs" => _cp_faq(out, ranges, Dict("op" => "D", "args" => Any[_cp_ix(var, out...)], "wrt" => "t")),
    "rhs" => _cp_faq(out, ranges, rhs)
)

_cp_model(@nospecialize(index_sets), @nospecialize(variables), @nospecialize(equations)) = Dict{String, Any}(
    "esm" => "2.6.0",
    "metadata" => Dict("name" => "cell_program_levels"),
    "index_sets" => Dict(k => Dict("kind" => "interval", "size" => n) for (k, n) in index_sets),
    "models" => Dict("M" => Dict("variables" => variables, "equations" => equations)),
)

function _cp_columns(levels, n, declared, mode)
    pair = Dict{String, Any}("type" => "unknown")
    declared && (pair["shape"] = ["lev", "col"])
    vars = Dict(
        "x" => Dict("type" => "unknown", "shape" => ["lev"], "default" => 1.0),
        "pair" => pair
    )
    k = Dict("from" => "lev")
    ranges = Dict("k" => k, "e" => declared ? Dict("from" => "col") : Any[1, 1, n])
    body = Dict("op" => "*", "args" => Any[_cp_ix("x", "k"), "e"])
    eqs = Any[Dict("lhs" => "pair", "rhs" => _cp_faq(["k", "e"], ranges, body))]
    read = _cp_ix("pair", "k", 2)
    if mode == :two
        read = Dict("op" => "+", "args" => Any[read, _cp_ix("pair", "k", n)])
    elseif mode == :chain
        vars["scaled"] = Dict("type" => "unknown")
        push!(eqs, Dict("lhs" => "scaled", "rhs" => Dict("op" => "*", "args" => Any[2, "pair"])))
        read = _cp_ix("scaled", "k", 2)
    end
    push!(eqs, _cp_deq("x", ["k"], Dict("k" => k), read))
    return _cp_model(["lev" => levels, "col" => n], vars, eqs)
end
