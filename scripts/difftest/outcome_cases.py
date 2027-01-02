"""Random ESM documents for the outcome comparison (`outcome.py`).

Each family draws documents, valid and invalid, around one part of the spec. A
family must not avoid documents on which the participants are known to
disagree: those belong in `known_disagreements.json`.
"""

from hypothesis import strategies as st

MODEL = "M"
VERSION = "2.8.0"
AXES = {"x": 3, "y": 2}
SYMBOLS = st.sampled_from(("i", "j", "k", "1", "2"))
SMALL = st.integers(-4, 4)


def node(op, *args, **fields):
    return {"op": op, "args": list(args), **fields}


def call(name, value=None, **bindings):
    """A call of `name`, whose parameter is `p` unless given by name."""
    return node("apply_operator", name=name, bindings=bindings or {"p": value})


def faq(output, ranges, expr, **fields):
    return node("faq", output_idx=output, ranges=ranges, expr=expr, **fields)


def over(axis):
    return {"from": axis}


def unknown(*shape, units="1"):
    return {"type": "unknown", "units": units} | ({"shape": list(shape)} if shape else {})


def parameter(default, *shape, units="1", **fields):
    return unknown(*shape, units=units) | {"type": "parameter", "default": default} | fields


def eq(lhs, rhs):
    return {"lhs": lhs, "rhs": rhs}


def ddt(name):
    return node("D", name, wrt="t")


def model(variables, equations, observe=(), **fields):
    """A model whose test observes `observe`: names, or (name, {axis: cell})."""
    assertions = [
        {"variable": name, "time": 0, "expected": 0} | ({"coords": coords} if coords else {})
        for name, coords in ((o, None) if isinstance(o, str) else o for o in observe)
    ]
    test = {"id": "probe", "time_span": {"start": 0, "end": 1}, "assertions": assertions}
    return (
        {"variables": variables, "equations": equations}
        | fields
        | ({"tests": [test]} if assertions else {})
    )


def document(main, axes=AXES, **fields):
    sets = {name: {"kind": "interval", "size": size} for name, size in axes.items()}
    return {
        "esm": VERSION,
        "metadata": {"name": "OutcomeProbe", "description": "Generated outcome fixture"},
        "index_sets": sets,
        "models": {MODEL: main},
    } | fields


def case(main, verdict=None, **files):
    """A document and the files it refers to, by name.

    `verdict` is `(valid, rule)` where the spec plainly decides whether the
    document is valid. Without it, participants that are all wrong in the same
    way would go unnoticed.
    """
    documents = {"main.esm": main} | {f"{name}.esm": content for name, content in files.items()}
    return {"files": documents, "verdict": verdict}


def grid(*cells):
    return node("const", value=list(cells))


def cells(name, **axes):
    """Every cell of `name` over `axes`, as observations."""
    coords = [{}]
    for axis, size in axes.items():
        coords = [c | {axis: i} for c in coords for i in range(1, size + 1)]
    return [(name, c) for c in coords]


@st.composite
def ranges(draw):
    """A reduction whose symbols may lack a range, have one twice, or look like numbers."""
    row, column = draw(SYMBOLS), draw(SYMBOLS)
    declared = {row: over("x"), column: over("y")}
    for symbol in (row, column):
        if draw(st.integers(0, 3)) == 0:
            declared.pop(symbol, None)
    output = draw(st.sampled_from(([row], [row, 1], [row, row], [column])))
    body = draw(
        st.sampled_from(
            (node("index", "A", row, column), node("*", node("index", "A", row, column), 2))
        )
    )
    verdict = None
    if {row, column} & {"1", "2"}:
        verdict = (False, "number-as-index-name")
    elif {row, column} - declared.keys():
        verdict = (False, "loop-without-range")
    return case(
        document(
            model(
                {"A": unknown("x", "y"), "v": unknown("x")},
                [eq("A", grid([1, 2], [3, 4], [5, 6])), eq("v", faq(output, declared, body))],
                cells("v", x=3),
            )
        ),
        verdict,
    )


@st.composite
def calls(draw):
    """Chains of definitions that pass values, loop symbols and axes, and may repeat an argument."""
    deep = draw(st.integers(0, 9)) == 0
    depth = 40 if deep else draw(st.integers(1, 4))
    repeat = draw(st.booleans())
    nested = draw(st.booleans())
    # The deep chains differ in form only: each can cost the whole time limit.
    added, start = (1, 1) if deep else (draw(SMALL), draw(SMALL))
    operators = {"f0": {"params": ["p"], "body": node("+", "p", added)}}
    for level in range(1, depth):
        inner = call(f"f{level - 1}", "p")
        operators[f"f{level}"] = {
            "params": ["p"],
            "body": node("*", 0.5, node("+", inner, inner)) if repeat else node("-", inner),
        }
    value = "a"
    if nested:
        for level in range(depth):
            value = call("twice", value)
        operators["twice"] = {
            "params": ["p"],
            "body": node("*", 0.5, node("+", "p", "p")) if repeat else node("-", "p"),
        }
    return case(
        document(
            model(
                {"a": parameter(start), "r": unknown()},
                [eq("r", call(f"f{depth - 1}", value))],
                ["r"],
                operators=operators,
            )
        )
    )


@st.composite
def loop_parameters(draw):
    """A definition that uses its parameter to name a loop, an output index or a gather's subscript."""
    symbol = draw(st.sampled_from(("i", "j", "z")))
    passed = draw(st.sampled_from(("i", "j", "z", "a")))
    output = draw(st.sampled_from(([symbol], ["p"], [])))
    body = faq(output, {"p": over("x")}, node("*", "q", node("index", "b", "p")))
    operators = {"total": {"params": ["p", "q"], "body": body}}
    shape = ["x"] if output else []
    # An array for `q` applies the call to each of its cells.
    factor = draw(st.sampled_from(("a", "b", 2)))
    shape = shape or ["x"] * (factor == "b")
    result = call("total", p=passed, q=factor)
    if draw(st.booleans()):
        # The same call once per cell of an equation written for one element.
        result = node("+", result, node("index", "b", "i")) if not output else result
        shape = ["x"]
    left = faq(["i"], {"i": over("x")}, node("index", "v", "i")) if shape and not output else "v"
    return case(
        document(
            model(
                {"a": parameter(1), "b": unknown("x"), "v": unknown(*shape)},
                [eq("b", grid(1, 2, 3)), eq(left, result)],
                cells("v", x=3) if shape else ["v"],
                operators=operators,
            )
        )
    )


def box(value, derivative):
    return model(
        {"k": parameter(value), "s": unknown(), "o": unknown()},
        [eq(ddt("s") if derivative else "s", node("*", "k", 2)), eq("o", call("own", q="s"))],
        operators={"own": {"params": ["q"], "body": node("+", "q", "k")}},
    )


@st.composite
def siblings(draw):
    """Many subsystems that each use their own definition."""
    count = draw(st.sampled_from((1, 2, 3, 1600)))
    derivative = draw(st.booleans()) and count < 1600
    subsystems = {f"S{i}": box(i % 5, derivative) for i in range(count)}
    return case(
        document(
            model(
                {"r": unknown()},
                [eq("r", node("+", "S0.o", f"S{count - 1}.k"))],
                [] if derivative else ["r"],
                subsystems=subsystems,
            )
        )
    )


@st.composite
def mounts(draw):
    """A component in another file, mounted plainly or once per cell of an axis."""
    reactions = draw(st.booleans())
    lifted = draw(st.booleans())
    if reactions:
        inner = {
            "species": {"A": {"units": "1", "default": 1}, "B": {"units": "1", "default": 0}},
            "parameters": {"k": {"units": "1/s", "default": 0.5}},
            "reactions": [
                {
                    "id": "R1",
                    "substrates": [{"species": "A", "stoichiometry": 1}],
                    "products": [{"species": "B", "stoichiometry": 1}],
                    "rate": "k",
                }
            ],
        }
        part = {k: v for k, v in document({}).items() if k not in ("models", "index_sets")}
        part["reaction_systems"] = {"Part": inner}
    else:
        part = document(box(draw(SMALL), draw(st.booleans())), axes={})
    mount = {"ref": "./part.esm"}
    if lifted:
        mount["lift_over"] = ["x"]
    main = model(
        {"a": parameter(1), "r": unknown()}, [eq("r", "a")], ["r"], subsystems={"P": mount}
    )
    verdict = None if lifted else (True, "mounted-component")
    return case(document(main), verdict, part=part)


@st.composite
def cycles(draw):
    """Scalars that may depend on each other directly, by a subscript or through a definition."""

    def read(name):
        subscript = node("index", "A", name)
        return draw(st.sampled_from((name, node("+", name, 1), subscript, call("pick", name))))

    equations = [eq("A", grid(1, 2, 3)), eq("m", read(draw(st.sampled_from(("n", "a")))))]
    equations.append(eq("n", read("m")))
    return case(
        document(
            model(
                {"A": unknown("x"), "a": parameter(1), "m": unknown(), "n": unknown()},
                equations,
                ["n"],
                operators={"pick": {"params": ["p"], "body": node("index", "A", "p")}},
            )
        )
    )


@st.composite
def units(draw):
    """Defaults in other units, mixed units, angles in degrees, and names used repeatedly."""
    unit = draw(st.sampled_from(("m", "K", "degC", "deg", "1", "kg", "Pa")))
    written = draw(st.sampled_from((None, "km", "degC", "degF", "K", "rad", "s", "hPa")))
    extra = {} if written is None else {"default_units": written}
    name = draw(st.sampled_from(("a", "missing")))
    rhs = draw(
        st.sampled_from(
            (
                name,
                node("+", name, name),
                node("+", name, "b"),
                node("*", "b", node("+", name, name)),
                node("sin", name),
                node("cos", node("*", 2, name)),
            )
        )
    )
    result = draw(st.sampled_from((unit, "1", "s")))
    return case(
        document(
            model(
                {
                    "a": parameter(draw(st.sampled_from((1, 30, 90))), units=unit, **extra),
                    "b": parameter(2, units=draw(st.sampled_from((unit, "s")))),
                    "r": unknown(units=result),
                },
                [eq("r", rhs)],
                ["r"],
            )
        )
    )


@st.composite
def array_operands(draw):
    """A bare array or declared name where a per-cell equation needs a number."""
    bare = draw(st.sampled_from(("b", "a", "c", node("index", "b", "i"), "i")))
    op = draw(st.sampled_from(("+", "*", "-")))
    term = node(op, node("index", "b", "i"), bare)
    if draw(st.booleans()):
        term = node("+", term, faq([], {"k": over("x")}, node(op, node("index", "b", "k"), bare)))
    ranged = {"i": over("x")}
    if draw(st.booleans()):
        equation = eq("v", faq(["i"], ranged, term))
    else:
        equation = eq(faq(["i"], ranged, node("index", "v", "i")), term)
    return case(
        document(
            model(
                {"a": parameter(3), "b": unknown("x"), "c": unknown("y"), "v": unknown("x")},
                [eq("b", grid(1, 2, 3)), eq("c", grid(4, 5)), equation],
                cells("v", x=3),
            )
        )
    )


@st.composite
def stencils(draw):
    """A tendency that reads neighbours, with the loop symbol possibly read as a number."""
    shift = draw(st.sampled_from((-1, 0, 1)))
    term = node("-", node("index", "u", node("+", "i", shift)), node("index", "u", "i"))
    bare = draw(st.booleans())
    if bare and draw(st.booleans()):
        # Regions of an array, whose symbol the whole equation may read.
        term = node("makearray", regions=[[[1, 2]], [[3, 3]]], values=[term, 0])
    term = draw(
        st.sampled_from((term, node("+", term, "i"), node("*", term, node("index", "b", "i"))))
    )
    equations = [eq("b", grid(1, 2, 3))]
    if bare:
        equations.append(eq(ddt("u"), term))
    else:
        left = faq(["i"], {"i": [1, 2]}, ddt(node("index", "u", "i")))
        equations += [eq(left, term), eq(ddt(node("index", "u", 3)), 0)]
    return case(
        document(
            model(
                {"b": unknown("x"), "u": unknown("x") | {"default": 1}},
                equations,
                cells("u", x=3),
            )
        )
    )


@st.composite
def recurrences(draw):
    """Running definitions: fixed or growing windows, whole or in pieces, alone or in pairs."""
    size = draw(st.integers(2, 5))
    window = draw(st.sampled_from(("previous", "all")))
    pieces = draw(st.booleans())
    pair = draw(st.booleans())
    source = "w" if pair else "v"

    def earlier(name):
        if window == "previous":
            return node("index", name, node("-", "i", 1))
        return faq([], {"k": [1, node("-", "i", 1)]}, node("index", name, node("-", "i", "k")))

    def define(name, read):
        if pieces:
            rest = faq(["i"], {"i": [2, size]}, node("index", name, "i"))
            return [
                eq(node("index", name, 1), draw(SMALL)),
                eq(rest, node("+", earlier(read), 1)),
            ]
        step = node("ifelse", node("==", "i", 1), draw(SMALL), node("+", earlier(read), 1))
        return [eq(name, faq(["i"], {"i": over("x")}, step))]

    equations = define("v", source) + (define("w", "v") if pair else [])
    variables = {"v": unknown("x")} | ({"w": unknown("x")} if pair else {})
    return case(document(model(variables, equations, cells("v", x=size)), axes={"x": size}))


@st.composite
def numbers(draw):
    """Number literals at the edges of what a binary64 and a 64-bit integer hold."""
    literal = draw(
        st.one_of(
            st.integers(-(2**63), 2**63 - 1),
            st.integers(2**53 - 2, 2**53 + 3),
            st.sampled_from((2**31, 2**63 - 1, -(2**63), 1e300, 1e16, 0.1)),
        )
    )
    return case(
        document(
            model(
                {"a": parameter(literal), "r": unknown(), "s": unknown()},
                [eq("r", node("-", literal, 1)), eq("s", node("-", "a", literal))],
                ["r", "s"],
            )
        )
    )


@st.composite
def array_reads(draw):
    """Reads of a cell or a row of a matrix, by any subscripts, through a reordering."""
    subscripts = draw(
        st.sampled_from(((1,), (2,), (2, 1), ("n",), ("n", "n"), (3, 2), (1, 3), ("ghost", 1)))
    )
    source = draw(
        st.sampled_from(
            (
                "A",
                node("transpose", "A"),
                node("transpose", "A", perm=[1, 0]),
                node("reshape", "A", shape=[2, 3]),
                node("reshape", node("transpose", "A"), shape=[3, 2]),
            )
        )
    )
    defined = draw(st.booleans())
    table = grid([1, 2], [3, 4], [5, 6])
    if defined:
        table = faq(
            ["i", "j"], {"i": over("x"), "j": over("y")}, node("+", "i", node("*", 10, "j"))
        )
    read = node("index", draw(st.sampled_from((source, "A"))), *subscripts)
    row = draw(st.booleans())
    return case(
        document(
            model(
                {"n": parameter(2), "A": unknown("x", "y"), "r": unknown(*["y"] * row)},
                [eq("A", table), eq("r", read)],
                cells("r", y=2) if row else ["r"],
            )
        ),
        (False, "undeclared-subscript") if "ghost" in subscripts else None,
    )


JOINED = (
    node("concat", "b", "c", axis=0),
    node("concat", "b", "s", axis=0),
    node("concat", grid(7, 8), "b", axis=0),
    node("reshape", grid(1, 2, 3, 4, 5), shape=[5]),
    node("broadcast", "s", grid(1, 2, 3, 4, 5), fn="+"),
)


@st.composite
def joins(draw):
    """Joined and unnamed arrays as a definition, an operand, an argument or an initial value."""
    joined = draw(st.sampled_from(JOINED))
    place = draw(st.sampled_from(("definition", "operand", "argument", "initial", "spread")))
    variables = {
        "s": parameter(9),
        "b": unknown("x"),
        "c": unknown("y"),
        "w": unknown("z", "y") if place == "spread" else unknown("z"),
    }
    equations = [eq("b", grid(1, 2, 3)), eq("c", grid(4, 5))]
    operators = {"double": {"params": ["p"], "body": node("broadcast", 2, "p", fn="*")}}
    if place in ("initial", "spread"):
        if place == "spread" and draw(st.booleans()):
            joined = node("broadcast", joined, "c", fn="+")
        equations += [eq(ddt("w"), 0), eq(node("ic", "w"), joined)]
    else:
        wrap = {
            "definition": lambda: joined,
            "operand": lambda: node("broadcast", joined, 1, fn="+"),
            "argument": lambda: call("double", joined),
        }[place]
        equations.append(eq("w", wrap()))
    observed = cells("w", z=5, y=2) if place == "spread" else cells("w", z=5)
    return case(
        document(
            model(variables, equations, observed, operators=operators),
            axes=AXES | {"z": 5},
        )
    )


@st.composite
def open_operators(draw):
    """Operators with no evaluator, which load and flatten but cannot run."""
    integral = node("integral", "v", var="z", lower=0, upper=draw(st.sampled_from((1, "a"))))
    gradient = node("grad", "v", dim="x")
    rhs = draw(st.sampled_from((integral, node("*", 2, integral), gradient)))
    variables = {
        "a": parameter(1),
        "v": unknown("x"),
        "r": unknown(*draw(st.sampled_from(((), ("x",))))),
    }
    return case(document(model(variables, [eq("v", grid(1, 2, 3)), eq("r", rhs)])))


@st.composite
def unusual_arrays(draw):
    """One-cell transposes and computed subscripts into arrays defined cell by cell."""
    rows, columns = draw(st.integers(1, 2)), draw(st.integers(1, 2))
    axes = {"x": rows, "y": columns}
    table = [[draw(SMALL) for _ in range(columns)] for _ in range(rows)]
    source = eq("A", node("broadcast", grid(*table), 2, fn=draw(st.sampled_from(("/", "+")))))
    if draw(st.booleans()):
        variables = {"A": unknown("x", "y"), "v": unknown("y", "x")}
        return case(
            document(
                model(
                    variables,
                    [source, eq("v", node("transpose", "A"))],
                    cells("v", y=columns, x=rows),
                ),
                axes=axes,
            )
        )
    picks = [draw(st.integers(1, rows)) for _ in range(columns)]
    read = node("index", "A", node("index", "q", "i"), "i")
    variables = {"A": unknown("x", "y"), "q": unknown("y"), "v": unknown("y")}
    equations = [source, eq("q", grid(*picks)), eq("v", faq(["i"], {"i": over("y")}, read))]
    return case(document(model(variables, equations, cells("v", y=columns)), axes=axes))


FAMILIES = {
    family.__name__: family
    for family in (
        ranges,
        calls,
        loop_parameters,
        siblings,
        mounts,
        cycles,
        units,
        array_operands,
        stencils,
        recurrences,
        numbers,
        array_reads,
        joins,
        open_operators,
        unusual_arrays,
    )
}
