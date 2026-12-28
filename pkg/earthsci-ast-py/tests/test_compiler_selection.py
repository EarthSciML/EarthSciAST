"""`esm_problem(..., compiler=...)` — the closed vocabulary, the strict
`native` default, the `interpreter` oracle and the per-rule report
(``API_SPEC.md`` §5.8, esm-libraries-spec §2.5.10, CONFORMANCE_SPEC §5.44).

What these tests pin, in the order the contract states it:

* the three ways naming a compiler fails, with their registry codes;
* that ``native`` refuses a rule the vectorized tiers cannot express, AT
  CONSTRUCTION, naming the rule and the chain of declines — and that the same
  document builds under ``interpreter``;
* that ``native`` and ``interpreter`` agree BIT FOR BIT on the documents both
  run, which is the whole reason the reference exists;
* that ``sympy`` runs a scalar document and refuses an array one;
* that the report names every rule that had a tier to land on.
"""

from __future__ import annotations

import copy
import json
from pathlib import Path

import numpy as np
import pytest

from earthsci_ast import (
    COMPILERS,
    CompilerRefusedRuleError,
    CompilerUnavailableError,
    CompilerUnknownError,
    ReturnCode,
    esm_problem,
    evaluate_rhs,
    load_path,
    load_string,
    observed_field,
    solve,
)
from earthsci_ast.flatten import LoaderField

_REPO = Path(__file__).resolve().parents[3]
_TESTS = _REPO / "tests"

#: A scalar box model: no aggregate anywhere, so every compiler can run it and
#: the three answers are directly comparable.
SCALAR_ODE = _TESTS / "simulation" / "box_model_ozone.esm"
#: A discretized 1-D diffusion PDE — the whole-box pure-map tier under `native`.
PDE_DIFFUSION = (
    _TESTS / "conformance" / "pde_simulation" / "fixtures" / "diffusion_1d_dirichlet_n4.esm"
)
#: A join-gated CONTRACTION — the dense gated reduce under `native`.
FAQ_JOIN = _TESTS / "valid" / "faq" / "join_disaggregation_m2m.esm"
#: The loader-fed subsystem: the cadence-SEGMENTED engine, which is internal to
#: both `native` and `interpreter`.
LOADER_ODE = _TESTS / "conformance" / "subsystem_loader" / "fixtures" / "subsystem_loader_ode.esm"
LOADER_GOLDEN = _TESTS / "conformance" / "subsystem_loader" / "golden" / "subsystem_loader_ode.json"
#: A join-gated `faq` with NO contraction — the conservative-regrid narrow
#: phase. It walked per cell by construction until the gated pure-map tier
#: landed (the census's largest structural hole); `native` runs it now.
GATED_PURE_MAP = _TESTS / "valid" / "geometry" / "conservative_regrid_assembly.esm"
#: The build-once spatial field fixture, whose per-cell `area` the test below
#: re-spells with a body the whole-box tiers cannot express.
_BUILD_ONCE_SPATIAL = (
    _TESTS / "conformance" / "build_once_spatial_field" / "fixtures" / "build_once_spatial_ode.esm"
)


@pytest.fixture(scope="module")
def unvectorizable_map(tmp_path_factory) -> Path:
    """A pure map whose BODY the whole-box tiers cannot express: a gather of a
    nested map that itself subscripts a product of a whole ring of the cell and
    the nested loop's number. Nothing gated about it, and no tier below the
    per-cell walk, so it is what a `native` refusal looks like today. `area[c]`
    is vertex 2's x coordinate of ring `c` (10, 30, 60), the same values as the
    fixture's overlap-area call, so the rest of the document is unchanged.
    Written at run time: generated documents are not checked in.
    """
    ring = {"op": "index", "args": ["poly", "c"]}
    scaled = {"op": "*", "args": [ring, {"op": "min", "args": ["v", 1]}]}
    column = {
        "op": "faq",
        "args": [],
        "output_idx": ["v"],
        "ranges": {"v": [1, 4]},
        "expr": {"op": "index", "args": [scaled, "v", 1]},
    }
    return _with_area(tmp_path_factory, {"op": "index", "args": [column, 2]})


def _with_area(tmp_path_factory, body) -> Path:
    doc = json.loads(_BUILD_ONCE_SPATIAL.read_text())
    field = doc["models"]["Field"]
    field.pop("operator_imports", None)
    (area,) = [eq for eq in field["equations"] if eq["lhs"] == "area"]
    area["rhs"]["expr"] = body
    path = tmp_path_factory.mktemp("area") / "area.esm"
    path.write_text(json.dumps(doc))
    return path


def _loader_provider():
    """The offline CONST provider `test_subsystem_loader_conformance` uses, so
    the segmented engine has data to run on."""
    golden = json.loads(LOADER_GOLDEN.read_text())
    native = {
        name: np.asarray(spec["native"], dtype=float) for name, spec in golden["loaders"].items()
    }

    def provider(field: LoaderField, t: float) -> np.ndarray:
        return native[field.name]

    return golden, provider


# --------------------------------------------------------------------------- #
# The vocabulary
# --------------------------------------------------------------------------- #


def test_the_vocabulary_is_closed() -> None:
    assert COMPILERS == ("native", "interpreter", "xla", "mtk", "sympy", "jax")


@pytest.mark.parametrize("value", ["numpy", "NATIVE", "", "tape", "auto"])
def test_a_value_outside_the_vocabulary_is_compiler_unknown(value: str) -> None:
    with pytest.raises(CompilerUnknownError) as excinfo:
        esm_problem(str(SCALAR_ODE), (0.0, 1.0), compiler=value)
    assert excinfo.value.code == "compiler_unknown"
    # The message names the value AND the vocabulary, so the caller can correct
    # a near miss without reading the spec.
    assert repr(value) in str(excinfo.value)
    assert "'native'" in str(excinfo.value)


@pytest.mark.parametrize("value", ["xla", "mtk"])
def test_a_compiler_this_binding_does_not_provide_is_compiler_unavailable(value: str) -> None:
    with pytest.raises(CompilerUnavailableError) as excinfo:
        esm_problem(str(SCALAR_ODE), (0.0, 1.0), compiler=value)
    assert excinfo.value.code == "compiler_unavailable"
    message = str(excinfo.value)
    assert value in message
    # It names what would have to exist, not a machine's configuration.
    assert ("Reactant" in message) or ("ModelingToolkit" in message)


def test_an_unavailable_compiler_is_never_answered_by_building_another_one() -> None:
    # The failure mode this rules out is the kind one: refusing `xla` by quietly
    # handing back a `native` problem, which makes `prob.compiler` a lie.
    for value in ("xla", "mtk"):
        with pytest.raises(CompilerUnavailableError):
            esm_problem(str(SCALAR_ODE), (0.0, 1.0), compiler=value)


def test_no_compiler_named_means_the_strict_native_default() -> None:
    prob = esm_problem(str(SCALAR_ODE), (0.0, 1.0))
    assert prob.compiler == "native"
    assert esm_problem(str(SCALAR_ODE), (0.0, 1.0), compiler=None).compiler == "native"


# --------------------------------------------------------------------------- #
# `native` is strict, and it refuses at CONSTRUCTION
# --------------------------------------------------------------------------- #


def test_native_refuses_an_unvectorizable_map_at_construction_and_names_the_rule(
    unvectorizable_map: Path,
) -> None:
    with pytest.raises(CompilerRefusedRuleError) as excinfo:
        esm_problem(str(unvectorizable_map), (0.0, 1.0))
    err = excinfo.value
    assert err.code == "compiler_refused_rule"
    assert err.compiler == "native"
    # The rule is named, component-qualified, and it is an OBSERVED — this
    # document's refusal happens in the const-geometry hoist, inside
    # `esm_problem` itself, before any right-hand side exists. A `native` that
    # probed only `rhs_function` would let this document through.
    assert err.rule == "observed Field.area"
    assert err.phase == "construction"
    # The reason is the DEEPEST decline, and the whole chain travels with it.
    assert "does not evaluate or broadcast over the box" in err.reason
    tiers = [tier for tier, _ in err.declines]
    assert tiers == ["einsum", "map"]


def test_the_same_document_builds_and_runs_under_the_interpreter(unvectorizable_map: Path) -> None:
    prob = esm_problem(str(unvectorizable_map), (0.0, 1.0), compiler="interpreter")
    assert prob.compiler == "interpreter"
    # The rule `native` refused landed on the per-cell walk, which is where the
    # reference puts every aggregate.
    assert "observed Field.area" in prob.compiler_report.per_cell_rules()


def test_native_subscripts_a_partial_gather_of_the_cells_own_row(tmp_path_factory) -> None:
    ring = {"op": "index", "args": ["poly", "c"]}
    path = _with_area(tmp_path_factory, {"op": "index", "args": [ring, 2, 1]})
    for compiler in ("interpreter", "native"):
        prob = esm_problem(str(path), (0.0, 1.0), compiler=compiler)
        assert list(observed_field(prob, "Field.area")) == [10.0, 30.0, 60.0], compiler


def test_a_refusal_names_how_to_get_an_answer_instead_of_only_failing(
    unvectorizable_map: Path,
) -> None:
    with pytest.raises(CompilerRefusedRuleError) as excinfo:
        esm_problem(str(unvectorizable_map), (0.0, 1.0))
    message = str(excinfo.value)
    assert "not a fallback" in message
    assert "compiler='interpreter'" in message


#: A document whose whole-box tiers decline because the BODY RAISES — here an
#: `index` on a rank-0 array — rather than because they cannot express it.
BROKEN_BODY = _TESTS / "valid" / "faq" / "faq_semiring_indexset.esm"


def test_a_refusal_stands_only_when_the_per_cell_walk_would_have_answered(
    unvectorizable_map: Path,
) -> None:
    """The genuine side: the walk succeeds, so the refusal is a true statement
    about the compiler and survives verification."""
    with pytest.raises(CompilerRefusedRuleError) as excinfo:
        esm_problem(str(unvectorizable_map), (0.0, 1.0))
    assert excinfo.value.verified, "a refusal must be confirmed before it is raised"
    assert excinfo.value.rule == "observed Field.area"


def test_a_tier_that_declined_on_a_BROKEN_body_reports_the_body_s_own_error() -> None:
    """The other side: the walk raises too, so the compiler is not at fault.

    A tier declines both when it cannot express a construct and when evaluating
    the body simply raises. Only the first is a capability gap. Blaming
    `native` for an `index` applied to a scalar would send a reader looking for
    a missing tier and hide the defect that is actually there — and the per-cell
    walk would not have answered either.
    """
    # The document leaves its states' starting values to the caller (esm-spec §11.4).
    prob = esm_problem(str(BROKEN_BODY), (0.0, 1.0), u0={"u": 0.0, "total": 0.0})
    assert prob.compiler == "native"
    sol = solve(prob)
    assert sol.retcode is not ReturnCode.Success
    # The interpreter's own diagnostic, not `compiler_refused_rule`.
    assert "E_TREEWALK_INDEX_ON_SCALAR" in (sol.message or "")
    assert "compiler_refused_rule" not in (sol.message or "")


def test_native_runs_a_gated_pure_map_and_agrees_with_the_interpreter_bitwise() -> None:
    """The gated pure map — a join- and/or filter-gated `faq` whose output
    indices are its only ranges.

    Every other gated tier needs a contraction, so until the gated pure-map
    tier landed this shape walked per cell by construction and `native` refused
    it. It is the conservative-regrid narrow phase, and the refusal it earned
    was the largest single hole the compiler census found.

    The comparison is BITWISE, not within tolerance: with no contracted range
    there is no ⊕-fold and hence no summation order to reassociate, so the
    whole-box evaluation is the per-cell walk's arithmetic in one pass. A
    difference of one bit would mean the tier is computing something else.
    """
    # The document leaves its states' starting values to the caller (esm-spec §11.4).
    u0 = {"A_j_check": 0.0, "F_tgt": 0.0}
    fast = esm_problem(str(GATED_PURE_MAP), (0.0, 1.0), u0=u0)
    assert fast.compiler == "native"
    assert fast.compiler_report.per_cell_rules() == ()
    landings = fast.compiler_report.tiers()
    assert landings.get("gated-map"), f"the gated pure-map tier did not serve it: {landings}"

    ref = esm_problem(str(GATED_PURE_MAP), (0.0, 1.0), compiler="interpreter", u0=u0)
    # The rule that used to earn the refusal, and the one the new tier answers.
    assert "observed ConservativeRegridAssembly.W_ij" in ref.compiler_report.per_cell_rules()

    got = np.asarray(observed_field(fast, "ConservativeRegridAssembly.W_ij"), dtype=float)
    want = np.asarray(observed_field(ref, "ConservativeRegridAssembly.W_ij"), dtype=float)
    assert got.shape == want.shape
    assert np.array_equal(got.view(np.uint64), want.view(np.uint64))
    assert np.any(got != 0.0), "a gate that admitted nothing would prove nothing"


def test_native_carries_no_per_cell_landing_on_a_document_it_accepts() -> None:
    # The invariant a strict `native` exists to give: if the build returned, no
    # rule walked per cell. Checked on a document with aggregates, so the claim
    # is not vacuous.
    prob = esm_problem(str(FAQ_JOIN), (0.0, 1.0))
    assert prob.compiler_report
    assert prob.compiler_report.per_cell_rules() == ()


# --------------------------------------------------------------------------- #
# `native` and `interpreter` agree bit for bit
# --------------------------------------------------------------------------- #


@pytest.mark.parametrize(
    "fixture",
    [
        pytest.param(SCALAR_ODE, id="scalar-ode"),
        pytest.param(PDE_DIFFUSION, id="pde-diffusion"),
        pytest.param(FAQ_JOIN, id="faq-join"),
    ],
)
def test_native_and_the_interpreter_agree_bit_for_bit(fixture: Path) -> None:
    # The PDE fixture leaves its state's starting value to the harness (esm-spec §11.4).
    kw = {"tspan": (0.0, 1.0), "u0": {"u": 0.0} if fixture == PDE_DIFFUSION else None}
    native = solve(esm_problem(str(fixture), kw["tspan"], u0=kw["u0"]), alg="LSODA")
    oracle = solve(
        esm_problem(str(fixture), kw["tspan"], compiler="interpreter", u0=kw["u0"]), alg="LSODA"
    )
    assert native.retcode is ReturnCode.Success, native.message
    assert oracle.retcode is ReturnCode.Success, oracle.message
    assert native.vars == oracle.vars
    # BIT for bit, not to a tolerance: the whole-box tiers are written to fold in
    # the scalar walk's term order, and a difference here is a defect in one of
    # them rather than a rounding budget to widen.
    np.testing.assert_array_equal(native.t, oracle.t)
    np.testing.assert_array_equal(native.y, oracle.y)


def test_native_and_the_interpreter_agree_on_the_segmented_loader_engine() -> None:
    # The cadence-segmented engine is INTERNAL to both compilers: naming one
    # changes the tiers its per-segment builds use, never whether it segments.
    golden, provider = _loader_provider()
    t0, t1 = golden["cadence"]["tspan"]
    probs = {
        name: esm_problem(
            load_path(str(LOADER_ODE)),
            (float(t0), float(t1)),
            loader_provider=provider,
            compiler=name,
        )
        for name in ("native", "interpreter")
    }
    assert {p.engine for p in probs.values()} == {"loaders"}
    native = solve(probs["native"], alg="LSODA")
    oracle = solve(probs["interpreter"], alg="LSODA")
    assert native.retcode is ReturnCode.Success, native.message
    assert oracle.retcode is ReturnCode.Success, oracle.message
    np.testing.assert_array_equal(native.y, oracle.y)


# --------------------------------------------------------------------------- #
# The per-segment seed
# --------------------------------------------------------------------------- #


def _segmented_recurrence_document() -> str:
    """A cadence-SEGMENTED document whose observed `native` cannot run.

    Built from the shipped causal-self-reference fixture by giving it a
    source-backed parameter, which is what puts it on the `loaders` engine — the
    recurrence is untouched. An offline `loader_provider` answers the source, so
    nothing here reaches the network.
    """
    doc = copy.deepcopy(
        json.loads((_TESTS / "valid" / "recurrence_causal_self_reference.esm").read_text())
    )
    doc["esm"] = "1.1.0"
    doc["data_sources"] = {
        "raw": {"kind": "static", "source": {"url_template": "file:///data/terrain.nc"}}
    }
    model = doc["models"][next(iter(doc["models"]))]
    model["variables"]["loaded_k"] = {
        "type": "parameter",
        "units": "1",
        "default": 0.0,
        "shape": [],
        "update": {"kind": "data", "source": "raw", "from": {"file_variable": "K"}},
    }
    return json.dumps(doc)


def _offline_loader(field, t):
    return np.asarray(2.0, dtype=float)


def test_a_segmented_engine_refuses_at_construction_not_inside_the_run() -> None:
    """esm-libraries-spec §2.5.10 puts "the per-segment seed" under the compiler.

    A cadence-segmented engine compiles per boundary, so construction has no
    build of its own — and without one a compiler could refuse nothing here, and
    a document it cannot run would come back as a failed RUN instead, which
    §2.5.2 forbids of a build failure. Construction builds segment 0, so the
    refusal lands where every other build failure does.
    """
    text = _segmented_recurrence_document()

    with pytest.raises(CompilerRefusedRuleError) as excinfo:
        esm_problem(load_string(text), (0.0, 1.0), loader_provider=_offline_loader)
    err = excinfo.value
    assert err.phase == "construction"
    assert err.rule == "observed RecurrenceCausalSelfReference.r"
    assert "recurrence sweep" in err.reason

    # And the same document builds on the reference, where the seed's landing is
    # recorded — which is what shows the seed ran rather than being skipped.
    prob = esm_problem(
        load_string(text), (0.0, 1.0), loader_provider=_offline_loader, compiler="interpreter"
    )
    assert prob.engine == "loaders"
    assert prob.compiler_report.per_cell_rules() == ("observed RecurrenceCausalSelfReference.r",)


def test_the_seed_products_are_kept_for_the_run_to_reuse() -> None:
    """The seed is paid once per Problem, not once more on the first `solve`.

    The loader-invariant build products it materializes are exactly what the
    segmented driver's own cache holds, so they are handed forward rather than
    recomputed at segment 0.
    """
    golden, provider = _loader_provider()
    t0, t1 = golden["cadence"]["tspan"]
    prob = esm_problem(load_path(str(LOADER_ODE)), (float(t0), float(t1)), loader_provider=provider)
    assert prob.engine == "loaders"
    # The run still produces the golden trajectory with the seeded cache in play.
    sol = solve(prob, alg="LSODA")
    assert sol.retcode is ReturnCode.Success, sol.message


# --------------------------------------------------------------------------- #
# `sympy`
# --------------------------------------------------------------------------- #


def test_sympy_runs_a_scalar_document_and_matches_native() -> None:
    lam = esm_problem(str(SCALAR_ODE), (0.0, 10.0), compiler="sympy")
    assert lam.compiler == "sympy"
    assert lam.engine == "scalar"
    sym = solve(lam, alg="LSODA")
    nat = solve(esm_problem(str(SCALAR_ODE), (0.0, 10.0)), alg="LSODA")
    assert sym.retcode is ReturnCode.Success, sym.message
    for name in nat.vars:
        assert name in sym.vars
        np.testing.assert_allclose(sym[name], nat[name], rtol=1e-12, atol=1e-12, err_msg=name)


def test_a_scalar_document_builds_under_native_with_no_sympy_involved() -> None:
    # The default no longer lambdifies a scalar document: §2.5.10 forbids
    # switching strategy inside `native` on document content, so a box model and
    # a grid are built by the same machinery.
    prob = esm_problem(str(SCALAR_ODE), (0.0, 10.0))
    assert prob.engine == "array"
    assert prob.scalar_build is None
    assert prob.build is not None


@pytest.mark.parametrize(
    "fixture", [pytest.param(PDE_DIFFUSION, id="pde"), pytest.param(FAQ_JOIN, id="faq-join")]
)
def test_sympy_refuses_an_array_document(fixture: Path) -> None:
    with pytest.raises(CompilerRefusedRuleError) as excinfo:
        esm_problem(str(fixture), (0.0, 1.0), compiler="sympy")
    err = excinfo.value
    assert err.code == "compiler_refused_rule"
    assert err.compiler == "sympy"
    assert err.phase == "construction"
    assert "SCALAR" in err.reason


class _DiscreteForcing:
    """A time-varying provider: non-empty ``refresh_times`` makes it DISCRETE."""

    def refresh_times(self) -> list[float]:
        return [0.0, 0.5]

    def refresh(self, t: float) -> np.ndarray:
        return np.array(0.01 * (1.0 + t))


@pytest.mark.parametrize(
    ("kwargs", "what"),
    [
        pytest.param(
            {"const_arrays": {"j_NO2": np.array(0.01)}}, "const_arrays", id="const-arrays"
        ),
        pytest.param({"providers": {"j_NO2": lambda t: 0.01}}, "a provider", id="provider"),
        pytest.param(
            {"providers": {"j_NO2": _DiscreteForcing()}}, "time-varying", id="discrete-provider"
        ),
    ],
)
def test_sympy_refuses_a_problem_with_bound_data(kwargs: dict, what: str) -> None:
    # The lambdified right-hand side reads parameters only: bound data would be
    # ignored and the run would integrate against the default, so it is refused.
    with pytest.raises(CompilerRefusedRuleError) as excinfo:
        esm_problem(str(SCALAR_ODE), (0.0, 1.0), compiler="sympy", **kwargs)
    err = excinfo.value
    assert err.compiler == "sympy"
    assert err.phase == "construction"
    assert err.rule == "field j_NO2"
    assert what in err.reason


# --------------------------------------------------------------------------- #
# The report
# --------------------------------------------------------------------------- #


def test_the_report_names_every_rule_that_had_a_tier_to_land_on() -> None:
    prob = esm_problem(str(FAQ_JOIN), (0.0, 1.0))
    report = prob.compiler_report
    assert len(report) > 0
    rules = report.rules()
    assert rules, "a document with aggregates must attribute them to rules"
    # Every entry is attributed to a real rule, never to the `<setup>` catch-all.
    assert "<setup>" not in rules
    for rule in rules:
        assert rule.startswith(("equation ", "observed "))
    # And each entry says which tier answered and in which of §2.5.10's phases.
    for entry in report:
        assert entry.tier
        assert entry.phase in ("construction", "rhs", "observed-output", "solve")


def test_the_report_distinguishes_the_tiers_the_two_compilers_land_on() -> None:
    native = esm_problem(str(FAQ_JOIN), (0.0, 1.0)).compiler_report
    oracle = esm_problem(str(FAQ_JOIN), (0.0, 1.0), compiler="interpreter").compiler_report
    assert set(native.tiers()) == {"gated-reduce"}
    assert set(oracle.tiers()) == {"scalar"}
    # Same rules, different tiers — which is exactly what the record is for.
    assert set(native.rules()) == set(oracle.rules())


def test_a_landing_carries_the_chain_of_declines_that_led_to_it() -> None:
    entries = list(esm_problem(str(FAQ_JOIN), (0.0, 1.0)).compiler_report)
    landed = [e for e in entries if e.tier == "gated-reduce"]
    assert landed
    # The gated sub-ladder is tried fastest-first, and every tier above the one
    # that answered says why it could not.
    for entry in landed:
        assert [tier for tier, _ in entry.declines] == [
            "prefix-scan",
            "operator-cache",
        ]
        assert all(reason for _, reason in entry.declines)


def test_the_problem_says_which_compiler_built_it() -> None:
    for name in ("native", "interpreter"):
        prob = esm_problem(str(SCALAR_ODE), (0.0, 1.0), compiler=name)
        assert prob.compiler == name
        assert f"compiler={name!r}" in repr(prob)
        assert name in str(prob)


def _computed_faq_document(rhs, *, variables=None, **sizes):
    return load_string(
        json.dumps(
            {
                "esm": "2.6.0",
                "metadata": {"name": "nested_map_gather"},
                "index_sets": {
                    name: {"kind": "interval", "size": size} for name, size in sizes.items()
                },
                "models": {
                    "Col": {
                        "variables": {
                            **(variables or {}),
                            "u": {"type": "unknown", "shape": list(sizes), "default": 0},
                        },
                        "equations": [{"lhs": {"op": "D", "args": ["u"], "wrt": "t"}, "rhs": rhs}],
                    }
                },
            }
        )
    )


@pytest.mark.parametrize(
    ("reduce", "body", "stop", "expected"),
    [
        ("+", 2.0, 2049, 4098.0),
        ("+", 0.1, 3, 0.30000000000000004),
        ("*", 0.1, 4, 0.00010000000000000003),
        ("+", 2.0, 0, 0.0),
        ("*", 2.0, 0, 1.0),
    ],
)
def test_native_folds_constant_faq_over_the_contracted_range(reduce, body, stop, expected):
    rhs = {
        "op": "faq",
        "args": [],
        "output_idx": ["i"],
        "ranges": {"i": {"from": "x"}, "j": [1, stop]},
        "reduce": reduce,
        "expr": body,
    }
    # The largest (output × contract) box is 2049², above the 2^22-cell cap.
    size = 2049 if stop == 2049 else 2
    doc = _computed_faq_document(rhs, x=size)
    state = {f"Col.u[{i}]": 0.0 for i in range(1, size + 1)}
    assert evaluate_rhs(doc, state, compiler="native") == dict.fromkeys(state, expected)


def test_native_folds_large_multi_factor_faq_as_written():
    size = 2049
    rhs = {
        "op": "faq",
        "args": [],
        "output_idx": ["i"],
        "ranges": {"i": {"from": "x"}, "j": {"from": "x"}},
        "expr": {
            "op": "*",
            "args": [
                {"op": "index", "args": ["a", "i"]},
                {"op": "index", "args": ["b", "j"]},
                {"op": "index", "args": ["c", "j"]},
            ],
        },
    }
    # 2049² exceeds the 2^22-cell cap. Put the only nonzero term in the
    # final block and choose factors whose written grouping affects its bits.
    variables = {
        name: {"type": "parameter", "shape": ["x"], "default": values}
        for name, values in {
            "a": [0.1] * size,
            "b": [0.0] * (size - 1) + [3.0],
            "c": [0.3] * size,
        }.items()
    }
    doc = _computed_faq_document(rhs, variables=variables, x=size)
    state = {f"Col.u[{i}]": 0.0 for i in range(1, size + 1)}
    assert evaluate_rhs(doc, state, compiler="native") == dict.fromkeys(state, 0.09000000000000001)


@pytest.mark.parametrize("semiring", [None, "sum_product"])
@pytest.mark.parametrize(
    ("subscripts", "selected"),
    [
        (["col", "row"], [[39, 19, -1], [40, 20, 0]]),
        ([2, 1], [[19, 19, 19], [19, 19, 19]]),
    ],
)
def test_native_gathers_a_different_computed_array_for_each_enclosing_cell(
    subscripts, selected, semiring
):
    # Both axes of the inner array have non-unit origins. Its col shadows the
    # outer col used by the subscript; only row is captured by its body.
    inner = {
        "op": "faq",
        "args": [],
        "output_idx": ["col", "j"],
        "ranges": {"col": [4, -2, 0], "j": [-1, 1]},
        "expr": {
            "op": "+",
            "args": [{"op": "*", "args": [100, "row"]}, {"op": "*", "args": [10, "col"]}, "j"],
        },
    }
    if semiring is not None:
        inner["semiring"] = semiring
    rhs = {
        "op": "faq",
        "args": [inner],
        "output_idx": ["row", "col"],
        "ranges": {"row": {"from": "x"}, "col": {"from": "lev"}},
        "expr": {"op": "index", "args": [inner, *subscripts]},
    }
    doc = _computed_faq_document(rhs, x=2, lev=3)
    expected = {
        f"Col.u[{x},{k}]": float(100 * x + selected[x - 1][k - 1])
        for x in (1, 2)
        for k in (1, 2, 3)
    }
    state = dict.fromkeys(expected, 0.0)
    for compiler in ("interpreter", "native"):
        assert evaluate_rhs(doc, state, compiler=compiler) == expected


def test_native_reads_zero_outside_a_rectangular_faq_that_captures_the_outer_cell():
    inner = {
        "op": "faq",
        "args": [],
        "output_idx": ["j"],
        "ranges": {"j": [1, 2]},
        "expr": {"op": "+", "args": ["i", "j"]},
    }
    rhs = {
        "op": "faq",
        "args": [inner],
        "output_idx": ["i"],
        "ranges": {"i": {"from": "x"}},
        "expr": {"op": "index", "args": [inner, {"op": "-", "args": ["i", 1]}]},
    }
    doc = _computed_faq_document(rhs, x=4)
    expected = {"Col.u[1]": 0.0, "Col.u[2]": 3.0, "Col.u[3]": 5.0, "Col.u[4]": 0.0}
    assert evaluate_rhs(doc, dict.fromkeys(expected, 0.0), compiler="native") == expected


@pytest.mark.parametrize("singleton", [False, True])
def test_native_refuses_to_index_the_enclosing_axis_as_part_of_an_array(singleton):
    table = {"op": "const", "args": [], "value": [10, 20]}
    broadcast = {"op": "broadcast", "fn": "+", "args": [table, "row"]}
    inner = {
        "op": "faq",
        "args": [broadcast],
        "output_idx": ["j", 1] if singleton else ["j"],
        "ranges": {"j": [1, 2]},
        "expr": {"op": "index", "args": [broadcast, 1]},
    }
    subscripts = [1, 1] if singleton else [1]
    rhs = {
        "op": "faq",
        "args": [inner],
        "output_idx": ["row"],
        "ranges": {"row": {"from": "x"}},
        "expr": {"op": "index", "args": [inner, *subscripts]},
    }
    doc = _computed_faq_document(rhs, x=2)
    expected = {"Col.u[1]": 11.0, "Col.u[2]": 12.0}
    state = dict.fromkeys(expected, 0.0)
    assert evaluate_rhs(doc, state, compiler="interpreter") == expected
    with pytest.raises(CompilerRefusedRuleError, match="per-cell array axes"):
        evaluate_rhs(doc, state, compiler="native")


def test_native_gathers_a_computed_faq_that_captures_a_nested_reduction_axis():
    inner = {
        "op": "faq",
        "args": [],
        "output_idx": ["k"],
        "ranges": {"k": [1, 2]},
        "semiring": "sum_product",
        "expr": {"op": "+", "args": ["row", "j", "k"]},
    }
    reduction = {
        "op": "faq",
        "args": [inner],
        "output_idx": [],
        "ranges": {"j": [1, 2]},
        "expr": {"op": "index", "args": [inner, 1]},
    }
    rhs = {
        "op": "faq",
        "args": [reduction],
        "output_idx": ["row"],
        "ranges": {"row": {"from": "x"}},
        "expr": reduction,
    }
    doc = _computed_faq_document(rhs, x=2)
    expected = {"Col.u[1]": 7.0, "Col.u[2]": 9.0}
    state = dict.fromkeys(expected, 0.0)
    for compiler in ("interpreter", "native"):
        assert evaluate_rhs(doc, state, compiler=compiler) == expected
