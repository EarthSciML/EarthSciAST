"""Tests for the coupled-system flattening implementation (spec §4.7.5)."""

import json

import pytest
from conftest import FIXTURES_ROOT, canonical_expr

from earthsci_ast import load_path, print_math
from earthsci_ast.flatten import (
    ConflictingDerivativeError,
    EquationCountMismatchError,
    VariableMapTransformError,
    VariableMapUnresolvedEndpointError,
    _namespace_expr,
    flatten,
)
from earthsci_ast.esm_types import (
    EsmFile,
    Metadata,
    Model,
    ModelVariable,
    Equation,
    ExprNode,
    ReactionSystem,
    Species,
    Parameter,
    Reaction,
    OperatorComposeCoupling,
    VariableMapCoupling,
)
from earthsci_ast.serialize import _serialize_expression
from earthsci_ast.validation import validate


def _text(expr) -> str:
    """An expression as JSON text, for checks that a name or an op appears in it."""
    return json.dumps(_serialize_expression(expr))


def _make_metadata() -> Metadata:
    return Metadata(title="test")


def _empty_file(**kwargs) -> EsmFile:
    base = dict(version="1.0.0", metadata=_make_metadata())
    base.update(kwargs)
    return EsmFile(**base)


def test_flatten_empty_raises():
    file = _empty_file()
    with pytest.raises(ValueError):
        flatten(file)


def test_flatten_single_model_namespaces_variables():
    var_T = ModelVariable(type="unknown", units="K", default=300.0, description="Temperature")
    var_k = ModelVariable(type="parameter", default=0.1)
    eq = Equation(
        lhs=ExprNode(op="D", args=["T"], wrt="t"),
        rhs=ExprNode(op="*", args=["k", "T"]),
    )
    model = Model(name="Atmos", variables={"T": var_T, "k": var_k}, equations=[eq])

    file = _empty_file(models={"Atmos": model})

    flat = flatten(file)
    assert "Atmos.T" in flat.state_variables
    assert "Atmos.k" in flat.parameters
    assert flat.state_variables["Atmos.T"].units == "K"
    assert flat.metadata.source_systems == ["Atmos"]
    assert len(flat.equations) == 1
    eq0 = flat.equations[0]
    assert eq0.source_system == "Atmos"
    assert "Atmos.T" in _text(eq0.lhs)
    assert "Atmos.k" in _text(eq0.rhs)
    assert "Atmos.T" in _text(eq0.rhs)
    # The Expr tree is preserved.
    assert isinstance(eq0.lhs, ExprNode)
    assert eq0.lhs.op == "D"


def test_flatten_reaction_system_namespaces_species_and_params():
    species = Species(name="O3", units="mol/L", default=1e-6)
    param = Parameter(name="k1", value=0.1, units="1/s")
    rs = ReactionSystem(name="Chem", species=[species], parameters=[param])

    file = _empty_file(reaction_systems={"Chem": rs})

    flat = flatten(file)
    assert "Chem.O3" in flat.state_variables
    assert "Chem.k1" in flat.parameters
    assert flat.metadata.source_systems == ["Chem"]


def test_flatten_rendering_of_negated_terms_and_call_arguments():
    negated = [{"op": "-", "args": [name]} for name in ("b", "c", "d")]
    sum_expr = {"op": "+", "args": ["a", *negated]}
    assert print_math(sum_expr, ["a", "b", "c", "d"], "typst") == "a + -b + -c + -d"
    call = {"op": "max", "args": [0, {"op": "-", "args": ["x", "y"]}]}
    assert print_math(call, ["x", "y"], "typst") == "max(0, x - y)"


def test_flatten_describes_coupling_event():
    file = load_path(FIXTURES_ROOT / "end_to_end" / "land_atmosphere_hydrology.esm")
    rules = flatten(file).metadata.coupling_rules
    assert "event(soil_moisture_saturation_runoff, continuous)" in rules


def _steady(name: str) -> Equation:
    """``D(name) ~ 0``: one equation for one unknown, so a test document whose
    point is not the balance still balances (esm-spec §4.9.4)."""
    return Equation(lhs=ExprNode(op="D", args=[name], wrt="t"), rhs=0)


def test_flatten_records_coupling_rules():
    var_x = ModelVariable(type="unknown")
    var_y = ModelVariable(type="parameter")
    model_a = Model(name="A", variables={"x": var_x}, equations=[_steady("x")])
    model_b = Model(name="B", variables={"y": var_y})

    coupling = VariableMapCoupling(
        from_var="A.x",
        to_var="B.y",
        transform="identity",
    )

    file = _empty_file(models={"A": model_a, "B": model_b}, coupling=[coupling])

    flat = flatten(file)
    assert any("variable_map" in r for r in flat.metadata.coupling_rules)


def test_flatten_recurses_into_subsystems():
    inner_var = ModelVariable(type="unknown")
    inner = Model(name="Inner", variables={"x": inner_var}, equations=[_steady("x")])
    outer_var = ModelVariable(type="unknown")
    outer = Model(
        name="Outer",
        variables={"y": outer_var},
        equations=[_steady("y")],
        subsystems={"Inner": inner},
    )

    file = _empty_file(models={"Outer": outer})

    flat = flatten(file)
    assert "Outer.y" in flat.state_variables
    assert "Outer.Inner.x" in flat.state_variables


def test_namespace_expr_qualifies_subsystem_local_refs():
    """A reference rooted at a SUBSYSTEM KEY of the model being namespaced is
    subsystem-local and must be qualified with the owner; a genuinely absolute
    reference (head not a local subsystem) is left alone. Regression for the
    camp_fire 'Unresolved symbol raw.fuel_model'."""
    assert _namespace_expr("u", "M") == "M.u"  # bare -> prefixed
    assert _namespace_expr("Other.x", "M", subsystem_keys={"raw"}) == "Other.x"  # absolute
    assert (
        _namespace_expr("raw.fuel_model", "LANDFIRE", subsystem_keys={"raw"})
        == "LANDFIRE.raw.fuel_model"
    )  # subsystem-local -> qualified
    assert _namespace_expr("raw.fuel_model", "LANDFIRE") == "raw.fuel_model"  # legacy: no keys
    assert (
        _namespace_expr("t", "M", leave_alone={"t"}, subsystem_keys={"t"}) == "t"
    )  # leave_alone wins


def test_flatten_qualifies_subsystem_local_expression_refs():
    """An observed unknown whose DEFINING EQUATION references a subsystem
    variable (`sub.v`) is qualified to `Outer.sub.v`, matching the lowered
    subsystem var — the pattern by which a model re-exposes a mounted data
    source (LANDFIRE's `fuel_model ~ raw.fuel_model`).

    Under esm 1.0.0 the definition is an ordinary equation with a bare-variable
    LHS, not a ``variables[out].expression`` field, so it is the equation the
    namespacing pass has to qualify."""
    inner = Model(
        name="Inner", variables={"v": ModelVariable(type="unknown")}, equations=[_steady("v")]
    )
    outer = Model(
        name="Outer",
        variables={"out": ModelVariable(type="unknown")},
        equations=[Equation(lhs="out", rhs="sub.v")],
        subsystems={"sub": inner},
    )
    flat = flatten(_empty_file(models={"Outer": outer}))
    eq = next(e for e in flat.equations if e.lhs == "Outer.out")
    assert eq.rhs == "Outer.sub.v"  # subsystem-local ref qualified
    assert "Outer.sub.v" in flat.state_variables  # matches the lowered subsystem var


# ----------------------------------------------------------------------------
# Reaction systems are lowered through derive_odes
# ----------------------------------------------------------------------------


def test_flatten_lowers_reaction_system_to_odes():
    """A reaction system with reactions should produce ODE equations."""
    species_a = Species(name="A")
    species_b = Species(name="B")
    k = Parameter(name="k", value=0.1)
    reaction = Reaction(
        name="forward",
        reactants={"A": 1.0},
        products={"B": 1.0},
        rate_constant=0.1,
    )
    rs = ReactionSystem(
        name="Chem",
        species=[species_a, species_b],
        parameters=[k],
        reactions=[reaction],
    )

    file = _empty_file(reaction_systems={"Chem": rs})

    flat = flatten(file)
    assert "Chem.A" in flat.state_variables
    assert "Chem.B" in flat.state_variables
    assert "Chem.k" in flat.parameters
    # Two ODE equations were derived (one for each species).
    assert len(flat.equations) == 2
    lhs_texts = [_text(eq.lhs) for eq in flat.equations]
    assert any("Chem.A" in s for s in lhs_texts)
    assert any("Chem.B" in s for s in lhs_texts)


# ----------------------------------------------------------------------------
# Independent variables track spatial operators
# ----------------------------------------------------------------------------


def test_flatten_independent_variables_default_to_t_only():
    var_x = ModelVariable(type="unknown")
    eq = Equation(
        lhs=ExprNode(op="D", args=["x"], wrt="t"),
        rhs="x",
    )
    model = Model(name="A", variables={"x": var_x}, equations=[eq])
    file = _empty_file(models={"A": model})
    flat = flatten(file)
    assert flat.independent_variables == ["t"]


def test_flatten_independent_variables_pick_up_grad():
    var_u = ModelVariable(type="unknown")
    eq = Equation(
        lhs=ExprNode(op="D", args=["u"], wrt="t"),
        rhs=ExprNode(op="grad", args=["u"], dim="x"),
    )
    model = Model(name="Adv", variables={"u": var_u}, equations=[eq])
    file = _empty_file(models={"Adv": model})
    flat = flatten(file)
    assert "t" in flat.independent_variables
    assert "x" in flat.independent_variables


# ----------------------------------------------------------------------------
# operator_compose merges equations and applies _var placeholders
# ----------------------------------------------------------------------------


def test_flatten_operator_compose_lhs_match_and_sum():
    """Two systems with D(O3, t) on LHS should merge into one summed equation.

    The entry carries a ``translate`` map naming the surviving spelling. It has
    to: `Chem.O3` and `Adv.O3` are two DECLARED STATES, the merge keeps one, and
    binding them on their shared local name alone leaves the choice of which
    unexpressed — which is `operator_compose_ambiguous_bare_name`
    (esm-libraries-spec §4.7.1 step 3, issue #195). This test used to rely on the
    bare-name fallback silently picking ``systems[0]``, which is exactly the
    behaviour that made an `operator_compose` entry mean different things in its
    two argument orders. What it ASSERTS is unchanged.
    """
    chem_o3 = ModelVariable(type="unknown")
    chem_eq = Equation(
        lhs=ExprNode(op="D", args=["O3"], wrt="t"),
        rhs=ExprNode(op="*", args=[-1, "O3"]),
    )
    chem = Model(name="Chem", variables={"O3": chem_o3}, equations=[chem_eq])

    adv_o3 = ModelVariable(type="unknown")
    adv_eq = Equation(
        lhs=ExprNode(op="D", args=["O3"], wrt="t"),
        rhs=ExprNode(op="grad", args=["O3"], dim="x"),
    )
    adv = Model(name="Adv", variables={"O3": adv_o3}, equations=[adv_eq])

    coupling = OperatorComposeCoupling(systems=["Chem", "Adv"], translate={"Chem.O3": "Adv.O3"})
    file = _empty_file(models={"Chem": chem, "Adv": adv}, coupling=[coupling])

    flat = flatten(file)
    # Only the merged equation survives — Chem retains the canonical LHS.
    chem_eqs = [e for e in flat.equations if "Chem.O3" in _text(e.lhs)]
    assert len(chem_eqs) == 1
    merged = chem_eqs[0]
    # The merged RHS contains BOTH the chemistry and advection terms.
    assert "Chem.O3" in _text(merged.rhs)
    assert "grad" in _text(merged.rhs)
    # The Adv equation was consumed — no orphan D(Adv.O3, t).
    assert not any("Adv.O3" in _text(e.lhs) for e in flat.equations)


def test_flatten_operator_compose_var_placeholder_expansion():
    """An advection system using _var should clone its equation per state var."""
    chem_a = ModelVariable(type="unknown")
    chem_b = ModelVariable(type="unknown")
    chem_eq_a = Equation(lhs=ExprNode(op="D", args=["A"], wrt="t"), rhs=0)
    chem_eq_b = Equation(lhs=ExprNode(op="D", args=["B"], wrt="t"), rhs=0)
    chem = Model(
        name="Chem", variables={"A": chem_a, "B": chem_b}, equations=[chem_eq_a, chem_eq_b]
    )

    adv_eq = Equation(
        lhs=ExprNode(op="D", args=["_var"], wrt="t"),
        rhs=ExprNode(op="grad", args=["_var"], dim="x"),
    )
    adv = Model(name="Adv", variables={}, equations=[adv_eq])

    coupling = OperatorComposeCoupling(systems=["Chem", "Adv"])
    file = _empty_file(models={"Chem": chem, "Adv": adv}, coupling=[coupling])

    flat = flatten(file)
    # Both A and B should now have advection terms summed into their equations.
    chem_eqs = [e for e in flat.equations if e.source_system == "Chem"]
    assert len(chem_eqs) == 2
    rhs_texts = [_text(e.rhs) for e in chem_eqs]
    assert any("Chem.A" in r and "grad" in r for r in rhs_texts)
    assert any("Chem.B" in r and "grad" in r for r in rhs_texts)


def test_flatten_operator_compose_chained_with_operator_as_a():
    """Chained compose entries over one state, with the OPERATOR as A, keep merging.

    Issue #173. `Sink` and `Src` each author `D(Chem.X, t)` directly -- B's
    variable under A's authorship, which §4.7.1 permits and `reseact.esm` is
    built on. Entry 1 consumes Chem's own equation and the sum lands in the
    component bag of `Sink`; unless step 4's attribution rule relocates it to
    `Chem`, entry 2 walks `Src` and `Chem`, sees no equation for `Chem.O3`, and
    merges nothing -- leaving TWO equations claiming `D(Chem.O3, t)` and a
    ConflictingDerivativeError for a document that is spec-valid.

    Independent of the shared corpus on purpose: the corpus is GENERATED from
    this binding, so a regression here would rewrite the expected answer rather
    than fail against it.
    """
    chem = Model(
        name="Chem",
        variables={
            "O3": ModelVariable(type="unknown"),
            "NO": ModelVariable(type="unknown"),
            "k1": ModelVariable(type="parameter", default=0.1),
            "k2": ModelVariable(type="parameter", default=0.2),
        },
        equations=[
            Equation(
                lhs=ExprNode(op="D", args=["O3"], wrt="t"),
                rhs=ExprNode(op="*", args=[ExprNode(op="-", args=["k1"]), "O3"]),
            ),
            Equation(
                lhs=ExprNode(op="D", args=["NO"], wrt="t"),
                rhs=ExprNode(op="*", args=[ExprNode(op="-", args=["k2"]), "NO"]),
            ),
        ],
    )
    sink = Model(
        name="Sink",
        variables={"kd": ModelVariable(type="parameter", default=0.01)},
        equations=[
            Equation(
                lhs=ExprNode(op="D", args=["Chem.O3"], wrt="t"),
                rhs=ExprNode(op="*", args=[ExprNode(op="-", args=["kd"]), "Chem.O3"]),
            ),
            Equation(
                lhs=ExprNode(op="D", args=["Chem.NO"], wrt="t"),
                rhs=ExprNode(op="*", args=[ExprNode(op="-", args=["kd"]), "Chem.NO"]),
            ),
        ],
    )
    src = Model(
        name="Src",
        variables={"e": ModelVariable(type="parameter", default=2.0)},
        equations=[Equation(lhs=ExprNode(op="D", args=["Chem.O3"], wrt="t"), rhs="e")],
    )
    adv = Model(
        name="Adv",
        variables={"wind": ModelVariable(type="parameter", default=3.0)},
        equations=[
            Equation(
                lhs=ExprNode(op="D", args=["_var"], wrt="t"),
                rhs=ExprNode(
                    op="*",
                    args=[
                        ExprNode(op="-", args=["wind"]),
                        ExprNode(op="grad", args=["_var"]),
                    ],
                ),
            )
        ],
    )

    flat = flatten(
        _empty_file(
            models={"Chem": chem, "Sink": sink, "Src": src, "Adv": adv},
            coupling=[
                OperatorComposeCoupling(systems=["Sink", "Chem"]),
                OperatorComposeCoupling(systems=["Src", "Chem"]),
                OperatorComposeCoupling(systems=["Chem", "Adv"], lifting="pointwise"),
            ],
        )
    )

    # ONE equation per species, every chained contribution in its RHS. The
    # POSITIONS are the merge trail: each species trails to the entry that
    # merged it LAST, so NO (entry 1) comes ahead of O3 (entry 2).
    def neg(x):
        return {"op": "-", "args": [x]}

    def times(a, b):
        return {"op": "*", "args": [a, b]}

    def plus(a, b):
        return {"op": "+", "args": [a, b]}

    def ddt(x):
        return {"op": "D", "args": [x], "wrt": "t"}

    def transport(x):
        return times(neg("Adv.wind"), {"op": "grad", "args": [x]})

    assert [(canonical_expr(eq.lhs), canonical_expr(eq.rhs)) for eq in flat.equations] == [
        (
            canonical_expr(ddt("Chem.NO")),
            canonical_expr(
                plus(
                    plus(times(neg("Sink.kd"), "Chem.NO"), times(neg("Chem.k2"), "Chem.NO")),
                    transport("Chem.NO"),
                )
            ),
        ),
        (
            canonical_expr(ddt("Chem.O3")),
            canonical_expr(
                plus(
                    plus(
                        plus("Src.e", times(neg("Sink.kd"), "Chem.O3")),
                        times(neg("Chem.k1"), "Chem.O3"),
                    ),
                    transport("Chem.O3"),
                )
            ),
        ),
    ]
    assert sorted(flat.state_variables) == ["Chem.NO", "Chem.O3"]
    assert not flat.algebraic_variables


# ----------------------------------------------------------------------------
# variable_map substitutes parameters with shared variables
# ----------------------------------------------------------------------------


def test_flatten_variable_map_param_to_var():
    """variable_map(param_to_var) removes the parameter and substitutes refs."""
    chem_o3 = ModelVariable(type="unknown")
    chem_T = ModelVariable(type="parameter", default=298.0)
    chem_eq = Equation(
        lhs=ExprNode(op="D", args=["O3"], wrt="t"),
        rhs=ExprNode(op="*", args=["T", "O3"]),
    )
    chem = Model(
        name="Chem",
        variables={"O3": chem_o3, "T": chem_T},
        equations=[chem_eq],
    )

    geos_T = ModelVariable(type="unknown")
    geos = Model(name="GEOSFP", variables={"T": geos_T}, equations=[_steady("T")])

    coupling = VariableMapCoupling(
        from_var="GEOSFP.T",
        to_var="Chem.T",
        transform="param_to_var",
    )
    file = _empty_file(models={"Chem": chem, "GEOSFP": geos}, coupling=[coupling])

    flat = flatten(file)
    # Chem.T was promoted to a variable and removed from parameters.
    assert "Chem.T" not in flat.parameters
    # The chemistry equation now references GEOSFP.T.
    chem_eqs = [e for e in flat.equations if "Chem.O3" in _text(e.lhs)]
    assert len(chem_eqs) == 1
    assert "GEOSFP.T" in _text(chem_eqs[0].rhs)
    assert "Chem.T" not in _text(chem_eqs[0].rhs)


# ----------------------------------------------------------------------------
# variable_map endpoint resolution (esm-spec §4.6 / §10.4)
# ----------------------------------------------------------------------------


def _subsystem_map_file(to_endpoint: str) -> EsmFile:
    """A wrapper model whose SUBSYSTEM owns the coupling target.

    ``Src.T`` feeds the parameter ``Wrap.inner.gain``, which ``Wrap.inner``'s
    own ODE reads. ``to_endpoint`` is spelled by the caller so a wrong path can
    be probed against the same document.
    """
    src = Model(
        name="Src",
        variables={"T": ModelVariable(type="unknown")},
        equations=[Equation(lhs=ExprNode(op="D", args=["T"], wrt="t"), rhs=1.0)],
    )
    inner = Model(
        name="inner",
        variables={
            "gain": ModelVariable(type="parameter", default=0.0),
            "x": ModelVariable(type="unknown"),
        },
        equations=[Equation(lhs=ExprNode(op="D", args=["x"], wrt="t"), rhs="gain")],
    )
    wrap = Model(name="Wrap", subsystems={"inner": inner})
    vm = VariableMapCoupling(from_var="Src.T", to_var=to_endpoint, transform="param_to_var")
    return _empty_file(models={"Src": src, "Wrap": wrap}, coupling=[vm])


def test_flatten_variable_map_into_subsystem_parameter():
    """A `to` endpoint reaching INTO a subsystem resolves by its FULL dot path.

    The nested parameter is promoted away and the nested equation that read it
    now reads the source. This is the shape a two-segment endpoint resolver
    cannot express (issue #198 item 1).
    """
    flat = flatten(_subsystem_map_file("Wrap.inner.gain"))
    assert "Wrap.inner.gain" not in flat.parameters
    eqs = [e for e in flat.equations if "Wrap.inner.x" in _text(e.lhs)]
    assert len(eqs) == 1
    assert canonical_expr(eqs[0].rhs) == canonical_expr("Src.T")


def test_flatten_variable_map_unresolved_to_endpoint_raises():
    """A `to` spelled with a MISSING segment resolves to nothing.

    It used to flatten cleanly with the coupling silently dropped -- the target
    kept its declared default and nothing downstream could tell "applied" from
    "ignored".
    """
    with pytest.raises(VariableMapUnresolvedEndpointError) as exc:
        flatten(_subsystem_map_file("Wrap.gain"))
    assert "'to'" in str(exc.value)
    assert "Wrap.gain" in str(exc.value)


@pytest.mark.parametrize("name", ["k", "_var"])
def test_flatten_refuses_bare_name_in_connector_expression(name):
    """esm-spec §10.3: a bare name in a connector expression names nothing in
    the flattened system, so flatten refuses it with the code and pointer
    validate() reports, rather than emitting a bare name."""
    file = load_path(FIXTURES_ROOT / "valid" / "coupling_connector_independent_variable.esm")
    flatten(file)
    file.coupling[0].connector.equations[0].expression.args[1] = name
    with pytest.raises(VariableMapTransformError) as exc:
        flatten(file)
    assert exc.value.code == "undefined_variable"
    assert exc.value.pointer == "/coupling/0/connector/equations/0/expression"


def test_connector_adds_to_tendency_with_renamed_clock():
    file = load_path(FIXTURES_ROOT / "valid" / "coupling_connector_renamed_clock.esm")
    eq = flatten(file).equations[1]
    assert _serialize_expression(eq.lhs)["args"] == ["B.v"]
    # The connector term reads the renamed clock and is authored by the entry.
    assert _serialize_expression(eq.contributions[-1].expr) == {
        "op": "*",
        "args": ["A.u", {"op": "sin", "args": ["clock"]}],
    }
    assert [o.coupling for o in eq.contributions[-1].origins] == [0]


def test_validate_inline_variable_map_target_after_loading():
    fixture = FIXTURES_ROOT / "coupling/coupling_resolution_edge_cases.esm"
    file = load_path(fixture)
    result = validate(file)

    errors = [e for e in result.structural_errors if e.code == "unresolved_scoped_ref"]
    assert [(e.path, e.details["reference"]) for e in errors] == [
        ("/coupling/7/to", "EmptySystem.nonexistent_param"),
    ]
    assert not validate(_subsystem_map_file("Wrap.inner.gain")).structural_errors


def test_flatten_variable_map_unresolved_from_endpoint_raises():
    """A `from` that resolves to nothing is the NaN half.

    The substitution runs regardless, so every consumer of `to` was rewritten
    to a name no table binds.
    """
    file = _subsystem_map_file("Wrap.inner.gain")
    file.coupling[0].from_var = "Src.Nope.T"
    with pytest.raises(VariableMapUnresolvedEndpointError) as exc:
        flatten(file)
    assert "'from'" in str(exc.value)
    assert "Src.Nope.T" in str(exc.value)


# ----------------------------------------------------------------------------
# Conflict detection
# ----------------------------------------------------------------------------


def test_flatten_conflicting_derivatives_raise():
    """Two systems defining different equations for the same variable conflict."""
    a_var = ModelVariable(type="unknown")
    a_eq = Equation(lhs=ExprNode(op="D", args=["x"], wrt="t"), rhs="x")
    a = Model(name="A", variables={"x": a_var}, equations=[a_eq])

    b_var = ModelVariable(type="unknown")
    b_eq = Equation(
        lhs=ExprNode(op="D", args=["x"], wrt="t"),
        rhs=ExprNode(op="*", args=[-1, "x"]),
    )
    b = Model(name="B", variables={"x": b_var}, equations=[b_eq])

    # variable_map unifies A.x and B.x without operator_compose merging — the
    # resulting flat system would then have two distinct equations for the
    # same dependent variable.
    vm = VariableMapCoupling(
        from_var="A.x",
        to_var="B.x",
        transform="param_to_var",
    )
    file = _empty_file(models={"A": a, "B": b}, coupling=[vm])

    with pytest.raises(ConflictingDerivativeError):
        flatten(file)


def _two_systems_one_tendency(rhs_a, rhs_b):
    """`A.x` and `B.x` unified by a variable_map, each giving `D(x)` the RHS passed."""

    def model(name, rhs):
        return Model(
            name=name,
            variables={"x": ModelVariable(type="unknown")},
            equations=[Equation(lhs=ExprNode(op="D", args=["x"], wrt="t"), rhs=rhs)],
        )

    vm = VariableMapCoupling(from_var="A.x", to_var="B.x", transform="param_to_var")
    return _empty_file(models={"A": model("A", rhs_a), "B": model("B", rhs_b)}, coupling=[vm])


def _rate(**node):
    """`-1 * D(x)` with the given fields on the `D` node and `id` on the product."""
    product_id = node.pop("product_id", None)
    return ExprNode(op="*", args=[-1, ExprNode(op="D", args=["x"], **node)], id=product_id)


@pytest.mark.parametrize(
    ("rhs_a", "rhs_b"),
    [
        # An absent `wrt` means `t` (esm-spec §4.2).
        (_rate(), _rate(wrt="t")),
        # `id` addresses a node and `expect_cadence` asserts its class; neither
        # changes the value.
        (_rate(product_id="n1"), _rate()),
        (_rate(wrt="t", expect_cadence="continuous"), _rate()),
    ],
)
def test_flatten_same_rhs_in_two_systems_is_one_equation(rhs_a, rhs_b):
    """The same tendency written in two systems is a duplicate, not a conflict.

    The ``param_to_var`` edge onto the unknown ``B.x`` leaves ``B.x`` with no
    equation, so the composed system's count (esm-spec §4.9.4) refuses it; the
    count it reports is the coalesced one: one tendency, not two."""
    with pytest.raises(EquationCountMismatchError) as exc:
        flatten(_two_systems_one_tendency(rhs_a, rhs_b))
    assert (exc.value.equations, exc.value.untargeted) == (1, ["B.x"])


@pytest.mark.parametrize(
    ("rhs_a", "rhs_b"),
    [
        (_rate(wrt="t"), _rate(wrt="z")),
        (
            ExprNode(op="scheme", args=["x"], attrs={"order": 1}),
            ExprNode(op="scheme", args=["x"], attrs={"order": 2}),
        ),
    ],
)
def test_flatten_rhs_differing_in_meaning_still_conflicts(rhs_a, rhs_b):
    """A different `wrt` or different scheme parameters are different math."""
    with pytest.raises(ConflictingDerivativeError):
        flatten(_two_systems_one_tendency(rhs_a, rhs_b))


def test_flatten_preserves_identical_definitions_authored_by_one_system():
    model = Model(
        name="M",
        variables={name: ModelVariable(type="unknown") for name in ("u", "y")},
        equations=[
            Equation(lhs=ExprNode(op="D", args=["u"], wrt="t"), rhs=0),
            Equation(lhs="y", rhs=ExprNode(op="*", args=[2, "u"])),
            Equation(lhs="y", rhs=ExprNode(op="*", args=[2, "u"])),
        ],
    )
    # Both are kept, so the composed system has one equation too many
    # (esm-spec §4.9.4), and the count names the two that target `M.y`.
    with pytest.raises(EquationCountMismatchError) as exc:
        flatten(_empty_file(models={"M": model}))
    assert (exc.value.equations, exc.value.unknowns) == (3, 2)
    assert list(exc.value.overtargeted) == ["M.y"]
    assert len(exc.value.overtargeted["M.y"]) == 2


def test_flatten_same_system_multi_lhs_passes_through():
    """A single source system with two algebraic equations sharing an LHS is a
    legitimate DAE (e.g. equilibrium model: K = f(T) AND K = product([H+], [OH-])).
    flatten() must not raise — only cross-system conflicts are errors."""
    K_var = ModelVariable(type="unknown")
    OH_var = ModelVariable(type="unknown")
    H_var = ModelVariable(type="parameter", default=1e-4)
    Kref_var = ModelVariable(type="parameter", default=1e-8)

    eq_K_temp = Equation(lhs="K", rhs="K_ref")
    eq_K_prod = Equation(
        lhs="K",
        rhs=ExprNode(op="*", args=["H", "OH"]),
    )

    model = Model(
        name="Eq",
        variables={"K": K_var, "OH": OH_var, "H": H_var, "K_ref": Kref_var},
        equations=[eq_K_temp, eq_K_prod],
    )
    file = _empty_file(models={"Eq": model})

    flat = flatten(file)
    eqs_for_K = [e for e in flat.equations if canonical_expr(e.lhs) == canonical_expr("Eq.K")]
    assert len(eqs_for_K) == 2


# ----------------------------------------------------------------------------
# Empty input still raises
# ----------------------------------------------------------------------------


def test_flatten_empty_file_still_raises():
    file = _empty_file()
    with pytest.raises(ValueError):
        flatten(file)


# ----------------------------------------------------------------------------
# Pointwise lift: shaped operands are gathered per cell by index-set NAME
# (esm-spec §4.3.4, §10.5). Mirrors the Rust `pointwise_lift_*` unit tests.
# ----------------------------------------------------------------------------


def _lift_2d(operand, shapes: dict[str, list[str]]):
    """Lift ``D(C) = makearray / operand`` over a 2-D operator makearray on
    ``x`` (2) by ``y`` (3), with ``z`` (4) also declared and the given shaped
    variables, and return the lifted right-hand side's ``faq`` body."""
    from earthsci_ast.flatten import (
        FlattenedEquation,
        FlattenedSystem,
        FlattenedVariable,
        _apply_pointwise_lift,
    )

    makearray = ExprNode(
        op="makearray",
        regions=[[[1, 2], [1, 3]]],
        values=[ExprNode(op="index", args=["C", "i", "j"])],
    )
    flat = FlattenedSystem()
    flat.state_variables["C"] = FlattenedVariable(name="C", type="state")
    for name, shape in shapes.items():
        flat.parameters[name] = FlattenedVariable(name=name, type="parameter", shape=list(shape))
    flat.index_sets = {
        "x": {"kind": "interval", "size": 2},
        "y": {"kind": "interval", "size": 3},
        "z": {"kind": "interval", "size": 4},
    }
    flat.equations = [
        FlattenedEquation(
            lhs=ExprNode(op="D", args=["C"], wrt="t"),
            rhs=ExprNode(op="/", args=[makearray, operand]),
            source_system="M",
        )
    ]
    _apply_pointwise_lift(flat, [OperatorComposeCoupling(systems=["M", "A"], lifting="pointwise")])
    assert flat.lifted_shapes["C"] == (2, 3)
    assert flat.state_variables["C"].shape == ["x", "y"]
    rhs = flat.equations[0].rhs
    assert rhs.op == "faq"
    return rhs.expr


def _gather(*args):
    return ExprNode(op="index", args=list(args))


def test_pointwise_lift_indexes_a_shaped_operand():
    body = _lift_2d("m", {"m": ["x", "y"]})
    assert body.args[1] == _gather("m", "i", "j")


def test_pointwise_lift_gathers_a_lower_rank_operand_by_name():
    body = _lift_2d("p", {"p": ["y"]})
    assert body.args[1] == _gather("p", "j")


def test_pointwise_lift_gathers_a_permuted_operand_by_name():
    body = _lift_2d("m", {"m": ["y", "x"]})
    assert body.args[1] == _gather("m", "j", "i")


@pytest.mark.parametrize("shape", [["x", "z"], ["z"]])
def test_pointwise_lift_refuses_an_operand_on_a_foreign_index_set(shape):
    from earthsci_ast.flatten import DimensionPromotionError

    with pytest.raises(DimensionPromotionError) as exc:
        _lift_2d("f", {"f": shape})
    assert "'f'" in str(exc.value)
    assert "index set 'z'" in str(exc.value)


def test_pointwise_lift_leaves_a_whole_array_op_argument_bare():
    call = ExprNode(op="table_search", args=["p", "table"])
    body = _lift_2d(call, {"p": ["x"], "table": ["z"]})
    assert body.args[1].args[0] == _gather("p", "i")
    assert body.args[1].args[1] == "table"


def test_pointwise_lift_refuses_an_operand_of_a_whole_array_op():
    from earthsci_ast.flatten import DimensionPromotionError

    reshaped = ExprNode(op="reshape", args=["m"], shape=[6])
    with pytest.raises(DimensionPromotionError) as exc:
        _lift_2d(reshaped, {"m": ["x", "y"]})
    assert "'m'" in str(exc.value) and "'reshape'" in str(exc.value)


def test_definitions_in_regions_compose_region_by_region():
    """Each region takes the equation that writes the same elements (§4.7.1 step 3)."""
    flat = flatten(load_path(FIXTURES_ROOT / "coupling" / "compose_definitions_regions.esm"))
    assert len(flat.equations) == 2
    element = flat.equations[1]
    assert canonical_expr(element.lhs) == canonical_expr({"op": "index", "args": ["A.w", 3]})
    assert canonical_expr(element.rhs) == canonical_expr({"op": "+", "args": [6, 30]})
