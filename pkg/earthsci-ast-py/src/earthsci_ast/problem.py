"""The simulation EsmProblem — one noun, and the verbs that run it.

This module is the Python binding's whole simulation surface
(esm-libraries-spec §2.5, ``API_SPEC.md`` §5.8):

.. code-block:: python

    prob = esm_problem(input, tspan, p=..., u0=..., providers=...)   # build once
    sol  = solve(prob, alg="LSODA", abstol=1e-6, reltol=1e-4)        # run per knob-set
    sol["Chem.O3"]                                                    # index by NAME

``esm_problem`` absorbs the whole deterministic-per-document pipeline — the
pushdown rewrite, load, flatten, loader-extent discovery, the gated fetch of
provider data, and the compile of the right-hand side — because that work is
per-DOCUMENT, while ``solve``'s arguments are per-RUN. There is no ``simulate``:
it conflated the two, which is exactly why this binding had grown a second,
``prepare``-shaped entry point beside it. ``prepare`` and ``PreparedModel`` are
this module's ``esm_problem`` / :class:`EsmProblem` under a local name, and are
gone.

The vocabulary is SciML's in every binding (``API_SPEC.md`` §4), so this module
takes ``abstol`` / ``reltol`` / ``alg`` / ``saveat`` / ``tspan`` / ``u0`` / ``p``
— *not* SciPy's ``atol`` / ``rtol`` / ``method`` / ``t_eval``. A run reports its
outcome as a :class:`~earthsci_ast.simulation_common.ReturnCode`, never as a
boolean beside a sentence.

``pushdown_rewrite=True`` opts into the automatic projection-pushdown desugar
(:func:`earthsci_ast.pushdown_rewrite.desugar_pushdown`) at construction,
exactly as in Julia:

* the rewrite runs on the RAW authored document BEFORE parsing/flattening
  (see the raw-dict design note in :mod:`earthsci_ast.pushdown_rewrite`);
* the engine derives every provider gate from the rewrite's OWN record
  (``metadata.x_esd.pushdown.gated_select``) + the document coupling — the
  caller hand-authors NO gate dict;
* a ``providers`` entry the coupling routes onto a rewritten array is
  DEFERRED and fetched pre-sliced to the invented support set inside
  ``_build_numpy_rhs`` (pushdown hook 2), after value-invention has
  materialised the set's members.

Per esm-libraries-spec §2.5.9 the solver stays optional: importing this module
and CONSTRUCTING a EsmProblem never needs SciPy. Only :func:`solve`, :func:`init`,
:func:`step` and :func:`solve_all` do.
"""

from __future__ import annotations

import contextlib
import copy
import os
from collections.abc import Collection, Iterable, Mapping, Sequence
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Any, Callable

import numpy as np

from . import op_registry
from . import strip as _strip
from ._show import show_equation
from .classification import is_implicit_lhs
from .compiler import (
    CompilerPolicy,
    CompilerRefusedRuleError,
    CompilerReport,
    CompilerUnavailableError,
    phase_scope,
    resolve_compiler,
    use_policy,
)
from .elementwise_lift import lift_elementwise_applications
from .error_handling import CALLBACK_UNREGISTERED, JOIN_KEY_KIND
from .errors import MissingDataError
from .esm_types import CouplingType, EsmFile, Expr, ExprNode, is_aggregate_op
from .expr_walk import iter_children, walk_once
from .expression import DataSourceUnboundError, UnsupportedConstructError, free_variables
from .faq_body_arrays import read_body_arrays
from .flatten import (
    EquationCountMismatchError,
    FlattenedSystem,
    UnsupportedDimensionalityError,
    _check_flat_balance,
    _flatten_composed,
    _has_array_op,
    infer_variable_shapes,
    normalize_indexed_definitions,
)
from .json_walk import decode_document, pointer_token
from .numpy_interpreter import (
    _EVALUABLE_CORE_OPS,
    JoinKeyKindError,
    UnevaluableOperatorError,
    UnreachableSpatialOperatorError,
)
from .parse import load_document, load_path, wire_old_spellings
from .passes import document_pass_records, pass_switches, resolve_pushdown_switch
from .piecewise_definitions import combine_piecewise_definitions, read_arrays_at_cells
from .power_lowering import lower_flattened
from .precision import (
    Float32UnsupportedError,
    check_precisions,
    effective_element_types,
    refuse_tolerance,
)
from .pushdown_rewrite import (
    _inject_pushdown_aliases,
    _pushdown_coupling_pairs,
    _pushdown_provider_gates,
    desugar_pushdown,
)
from .reference_resolution import E_REF_UNDECLARED_INDEX_SET
from .sharing import sharing_expressions
from .simplification import simplify_flattened
from .simulation_array import (
    BuildInspection,
    _differentiated_lhs_target,
    _fill_build_inspection,
    _NumpyRhsBuild,
    _resolve_index_set_shape,
    _saveat_times,
    _simulate_with_numpy,
    classify_second_whole_definition,
    probe_output_time_observeds,
    refuse_ic_reads_state,
    rule_label,
    single_build,
)
from .simulation_common import (
    SCIPY_AVAILABLE,
    ReturnCode,
    IntegratorPrecision,
    Solution,
    _failure_result,
    _limit_iters,
    _retcode_for_error,
    _scipy_missing_message,
    canonicalize_const_array_keys,
    check_parameter_override_keys,
    flat_namespace_scope,
    resolve_merged_renames,
)
from .simulation_loaders import (
    LoaderProvider,
    _provider_is_discrete,
    _provider_sample_field,
    _simulate_with_discrete_providers,
    _simulate_with_loaders,
)
from .simulation_scalar import (
    _build_scalar_rhs,
    _ScalarRhsBuild,
    _simulate_scalar,
)

# `DEFAULT_ABSTOL` / `DEFAULT_RELTOL` are a pure RE-EXPORT here (see the note
# under `DEFAULT_ALG`): nothing in this module names them any more, because no
# entry point may default to a concrete tolerance — that would occupy level 1 of
# the §2.2.2 chain and the document could never win. Hence the `noqa`.
from .solver import (  # noqa: F401
    DEFAULT_ABSTOL,
    DEFAULT_RELTOL,
    reltol_source,
    resolve_tolerances,
)
from .state_precision import storing_states
from .solver_backend import SolveBackend, resolve_backend
from .sympy_bridge import SimulationError, _unbalanced
from .template_imports import resolve_template_machinery

__all__ = [
    "CallbackSet",
    "EnsembleProblem",
    "Integrator",
    "EsmProblem",
    "ReturnCode",
    "Solution",
    "callbacks",
    "esm_problem",
    "init",
    "observed_field",
    "remake",
    "solve",
    "solve_all",
    "step",
]

#: The default solver algorithm. ``alg`` is the canonical SciML spelling
#: (API_SPEC §4); this binding's ecosystem has no first-class algorithm object,
#: so a SciPy method NAME is accepted, which §2.5.3 explicitly permits.
DEFAULT_ALG = "LSODA"
# `DEFAULT_RELTOL` / `DEFAULT_ABSTOL` are imported at the top of this module from
# `solver.py`, which owns them because it also owns the §2.2.2 chain they sit at
# the bottom of. A second copy here would let the entry points and the bottom of
# that chain drift apart. They stay importable from this module under their
# historical names, but no entry point here uses them as a signature default:
# `solve` and `init` both take `None` and hand the chain a "caller said nothing",
# which is the only way the document can sit BETWEEN the call site and these.


def _discover_loader_extents(
    providers: dict[str, Any] | None,
    pd_gates: dict[str, dict],
    metaparameters: dict[str, int] | None,
    t0: float,
) -> tuple[dict[str, int], dict[str, Any]]:
    """The extent-discovery pre-pass (esm-spec §8.9.4, CONFORMANCE_SPEC §5.5).

    A loader whose record count is only knowable once the table is read declares
    ``extent: {"metaparameter": "N_REC"}``. This runs BEFORE metaparameters are
    closed at the loader API, so an index set declared ``size: "N_REC"`` is sized
    by the DATA rather than by a caller who counted rows first.

    Returns ``(metaparameters, discovered)`` — the closed metaparameter map, and
    the arrays already materialised here, keyed by provider, so the injection
    pass below REUSES them and never samples a loader twice.

    Three conditions are errors rather than a silent preference for one answer:
    a provider that both gates on a derived set and declares an extent (a gated
    slab's extent is the gating set's); two variables of one loader that
    disagree on the count (named, because that IS the alignment check); and a
    caller binding that contradicts the discovered value.
    """
    from .simulation_loaders import _provider_sample_field

    closed: dict[str, int] = {str(k): int(v) for k, v in (metaparameters or {}).items()}
    discovered: dict[str, Any] = {}
    discovered_by: dict[str, tuple[int, str]] = {}
    for k in sorted(str(x) for x in (providers or {})):
        prov = providers[k]  # type: ignore[index]
        mp = getattr(prov, "extent_metaparameter", None)
        if not mp:
            continue
        mp = str(mp)
        if k in pd_gates or getattr(prov, "gate_spec", None) is not None:
            raise SimulationError(
                f"esm_problem: provider '{k}' both GATES on a derived index set and "
                f"declares the extent metaparameter '{mp}'; a gated slab's extent "
                f"is the gating set's, not a discovered one"
            )
        try:
            arr = np.asarray(_provider_sample_field(prov, t0), dtype=float)
        except SimulationError:
            raise
        except Exception as exc:  # noqa: BLE001 — re-raised with the site named
            raise SimulationError(f"extent discovery for '{k}': {exc}") from exc
        n = int(arr.shape[0]) if arr.ndim else 0
        prev = discovered_by.get(mp)
        if prev is not None and prev[0] != n:
            raise SimulationError(
                f"esm_problem: loader extent '{mp}' is {prev[0]} from provider "
                f"'{prev[1]}' but {n} from '{k}' — the loader's variables are not "
                f"aligned on one record axis"
            )
        if prev is None and mp in closed and closed[mp] != n:
            raise SimulationError(
                f"esm_problem: metaparameter '{mp}' was closed at {closed[mp]} by the "
                f"caller but provider '{k}' discovers {n} records; drop the binding "
                f"and let the loader declare its own extent"
            )
        discovered_by[mp] = (n, k)
        closed[mp] = n
        discovered[k] = arr
    return closed, discovered


def _raw_document(input_: Any) -> tuple[dict | None, str | None]:
    """``(raw_dict, base_path)`` for a carrier the pushdown prepass can
    rewrite; ``(None, None)`` when the carrier is already typed."""
    if isinstance(input_, dict):
        return input_, None
    if isinstance(input_, (str, Path)) and os.path.isfile(str(input_)):
        with open(input_) as fh:
            return decode_document(fh.read(), input_), str(Path(input_).resolve().parent)
    return None, None


def _desugar_pushdown_for_build(raw: dict, model_name: str | None, **load_options) -> dict:
    """Apply the same single-gate model selection as the Rust build."""
    # A document that is not an object goes on to the loader's own diagnostic.
    models = raw.get("models") if isinstance(raw, dict) else None
    if model_name is not None or not isinstance(models, dict) or len(models) <= 1:
        return desugar_pushdown(raw, model_name=model_name, **load_options)
    matches = {}
    for name in sorted(models):
        rewritten = desugar_pushdown(raw, model_name=name, **load_options)
        if rewritten is not raw:
            matches[name] = rewritten
    if len(matches) > 1:
        raise SimulationError(
            f"the projection-pushdown rewrite matches models {', '.join(matches)}; "
            "a document records one pushdown gate, so build each of them on its own (pass model_name)"
        )
    return next(iter(matches.values()), raw)


def _has_template_import_edge(raw: Any) -> bool:
    """Does ``raw`` carry an esm-spec §9.7.2 import EDGE — at the top level of a
    library file, or inside a component?

    The pushdown prepass reads the RAW document, before the typed load, so an
    edge that is still unresolved hides the imported templates and index sets
    from the recogniser: the binning body reads as an unexpandable
    ``apply_operator`` and the rewrite silently declines, which costs
    the whole ungated fetch. Resolving is gated on this predicate rather than run
    unconditionally so a document with no edge reaches ``desugar_pushdown`` in
    exactly the bytes it does today (metaparameters unfolded, goldens unmoved).
    """
    if not isinstance(raw, dict):
        return False
    from .template_imports import _component_scopes

    return "operator_imports" in raw or any(
        "operator_imports" in comp for _path, comp in _component_scopes(raw)
    )


# --------------------------------------------------------------------------- #
# Callbacks (esm-libraries-spec §2.5.4)
# --------------------------------------------------------------------------- #


class CallbackSet(tuple):
    """An ordered, immutable set of callbacks, declared on a :class:`EsmProblem`.

    A callback is a callable ``(t, y)`` — ``t`` the output-time vector and ``y``
    the matching state/observed block — invoked once the run has produced its
    output nodes, and after every :meth:`Integrator.step`. Callbacks belong to
    the *document* (refreshing a provider buffer, writing an output stream), not
    to a particular run's tolerances, which is why they are declared at
    construction.

    A ``callback`` argument to :func:`solve` REPLACES this set entirely — it
    does not append, merge, or wrap (§2.5.4). Silent composition is the more
    dangerous default: a caller overriding a EsmProblem-level callback would
    otherwise get both, and two callbacks that each write output produce a wrong
    run rather than an error. To EXTEND rather than replace, read the set back
    and compose explicitly::

        solve(prob, callback=callbacks(prob) + my_extra_callback)
    """

    def __new__(cls, callbacks: Any = ()) -> CallbackSet:
        if callbacks is None:
            items: tuple = ()
        elif isinstance(callbacks, CallbackSet):
            items = tuple(callbacks)
        elif callable(callbacks):
            items = (callbacks,)
        elif isinstance(callbacks, Iterable):
            items = tuple(callbacks)
        else:
            raise TypeError(
                f"callback must be a callable, an iterable of callables, or a "
                f"CallbackSet; got {type(callbacks).__name__}"
            )
        for cb in items:
            if not callable(cb):
                raise TypeError(f"callback entry {cb!r} is not callable")
        return super().__new__(cls, items)

    def __add__(self, other: Any) -> CallbackSet:
        """Explicit composition — the sanctioned way to EXTEND a EsmProblem's set."""
        return CallbackSet(tuple(self) + tuple(CallbackSet(other)))

    def __call__(self, t: Any, y: Any) -> None:
        for cb in self:
            cb(t, y)

    def __repr__(self) -> str:  # pragma: no cover - display only
        return f"CallbackSet({list(self)!r})"


# --------------------------------------------------------------------------- #
# The EsmProblem
# --------------------------------------------------------------------------- #


@dataclass
class EsmProblem:
    """A document, built and ready to run (esm-libraries-spec §2.5.2).

    Construct one with :func:`esm_problem`; do not instantiate it directly. It
    holds everything deterministic-per-document — the flattened system, the
    materialized provider arrays, and the compiled right-hand side — so that
    :func:`solve` only varies the per-run knobs, and a parameter sweep pays the
    build cost once.

    ``p`` and ``u0`` are the SciML spellings of the parameter and initial-state
    bindings; both fix the DOCUMENT, so both live here rather than on
    :func:`solve`. :attr:`callbacks` is the EsmProblem's callback set — read it
    back with :func:`callbacks`.
    """

    flat: FlattenedSystem
    tspan: tuple[float, float]
    p: dict[str, float] = field(default_factory=dict)
    u0: dict[str, float] = field(default_factory=dict)
    #: The compiler that BUILT this problem — one member of §5.8's closed
    #: vocabulary, and the caller's choice, not the document's. Stable surface.
    compiler: str = "native"
    #: Per rule, the tier it landed on and what declined on the way
    #: (:class:`earthsci_ast.compiler.CompilerReport`). Stable surface; the
    #: record's shape is per-binding.
    compiler_report: CompilerReport = field(default_factory=CompilerReport)
    #: Which SEGMENTING MECHANIC :func:`solve` runs: ``"array"`` (one build for
    #: the whole span), ``"loaders"`` or ``"discrete_providers"`` (rebuild per
    #: cadence segment), or ``"scalar"`` (the lambdified SymPy form, reached
    #: only under ``compiler="sympy"``). Internal, not stable surface, and NOT
    #: the compiler: under one compiler every document is built by the same
    #: machinery, and this says only whether a refreshing forcing makes that
    #: machinery run per segment.
    engine: str = "scalar"
    #: The compiled NumPy right-hand side (array / PDE pathway), or ``None``.
    build: _NumpyRhsBuild | None = None
    #: The compiled lambdified SymPy right-hand side (scalar pathway), or ``None``.
    scalar_build: _ScalarRhsBuild | None = None
    #: Why :attr:`scalar_build` is ``None`` on a state-free document, or ``None``.
    #: Such a document's build product is the interpreter build in :attr:`build`,
    #: so a SymPy tier that cannot lower one of its bodies does not fail the
    #: construction — but the reason travels with the problem, so the calls that
    #: do need that tier raise WITH it rather than rediscovering it.
    scalar_build_error: Exception | None = None
    #: Merged build-time array registry: caller arrays + eagerly-materialized
    #: const providers + engine-derived pushdown products.
    const_arrays: dict[str, np.ndarray] = field(default_factory=dict)
    #: The provider objects as passed, kept for the pathways that sample them
    #: per cadence segment rather than once at build.
    providers: dict[str, Any] | None = None
    gated_provider_keys: list[str] = field(default_factory=list)
    doc: dict | None = None  # the (possibly rewritten) raw document
    #: The document's §2.2 `solver` block, captured at construction. Kept as its
    #: OWN field rather than read back out of :attr:`doc`, because ``doc`` is
    #: only populated on the pushdown-rewrite path — reading the block from
    #: there made the §2.2.2 chain dead code for every ordinary problem. ``None``
    #: when the document declares no block, or when the problem was built from a
    #: bare :class:`FlattenedSystem` (which carries no document at all).
    solver: Any = None
    model_name: str | None = None
    metaparameters: dict[str, int] = field(default_factory=dict)
    sample_time: float = 0.0
    #: SymPy's common-subexpression pass, as it was asked for. Meaningful only
    #: when :attr:`compiler` is ``"sympy"``; carried on every problem so
    #: :func:`remake` rebuilds with the setting the original build used.
    cse: bool = True
    loader_provider: Any = None
    provider_factory: Any = None
    #: The construction-time observability sink, kept only so the pathways that
    #: build per cadence SEGMENT (they have no construction-time build to fill
    #: it from) can fill it on their seed build. Extension seam, not stable API.
    inspect: BuildInspection | None = None
    callbacks: CallbackSet = field(default_factory=CallbackSet)
    # Loader-INVARIANT build products, shared with every EsmProblem `remake`
    # derives from this one so a substituted parameter never re-materializes
    # the conservative-regrid geometry or the value-invention join buffers.
    static_cache: dict[str, Any] = field(default_factory=dict)
    #: Segment 0 of a cadence-segmented run, built at construction so the
    #: compiler has something to refuse here (esm-libraries-spec §2.5.10, "the
    #: per-segment seed") and handed to :func:`solve` so the providers are
    #: sampled once. ``None`` for every one-shot engine. Internal.
    segment_seed: Any = None
    #: What ``strip`` removed (:class:`earthsci_ast.strip.StrippedConstructs`),
    #: or ``None`` when the Problem was built without ``strip`` (API_SPEC §5.8,
    #: "Strip and expose").
    stripped: Any = None
    #: Which shaped parameters are inputs of the compiled programs.
    runtime_array_parameters: bool | frozenset[str] = False
    #: Per-axis gather policies supplied for fixed arrays.
    const_array_boundaries: Mapping[str, Sequence[str]] = field(default_factory=dict)

    def __repr__(self) -> str:  # pragma: no cover - display only
        return (
            f"EsmProblem(compiler={self.compiler!r}, engine={self.engine!r}, "
            f"tspan={self.tspan!r}, states={len(self.flat.state_variables)}, "
            f"params={len(self.flat.parameters)})"
        )

    def __str__(self) -> str:  # pragma: no cover - display only
        tiers = self.compiler_report.tiers()
        summary = (
            ", ".join(f"{k}×{v}" for k, v in sorted(tiers.items())) if tiers else "no aggregates"
        )
        return (
            f"EsmProblem built with compiler={self.compiler!r} "
            f"({len(self.flat.state_variables)} states, "
            f"{len(self.flat.parameters)} params) — tiers: {summary}"
        )

    def observed_field(self, name: str):
        """Convenience for ``observed_field(prob, name)``."""
        return observed_field(self, name)


def esm_problem(
    input: Any,
    tspan: tuple[float, float],
    *,
    p: dict[str, float] | None = None,
    u0: dict[str, float] | None = None,
    providers: dict[str, Any] | None = None,
    model_name: str | None = None,
    metaparameters: dict[str, int] | None = None,
    base_path: str | None = None,
    sample_time: float | None = None,
    const_arrays: dict[str, Any] | None = None,
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
    cse: bool = True,
    callback: Any = None,
    loader_provider: LoaderProvider | None = None,
    provider_factory: Callable | None = None,
    inspect: BuildInspection | None = None,
    pushdown_rewrite: bool = False,
    compiler: str | None = None,
    strip: Iterable[str] = (),
    passes: Mapping[str, bool] | str | None = None,
    runtime_array_parameters: bool | Collection[str] = False,
) -> EsmProblem:
    """Build a document into a runnable :class:`EsmProblem` (esm-libraries-spec §2.5.2).

    This runs the whole deterministic-per-document pipeline ONCE — the pushdown
    rewrite, load, flatten, loader-extent discovery, the gated fetch of provider
    data, and the compile of the right-hand side — and returns the EsmProblem
    :func:`solve` runs. Nothing is integrated here, and SciPy is not needed
    (§2.5.9).

    Parameters
    ----------
    input:
        The document: a path to an ``.esm`` file, a native ``dict``, an
        :class:`~earthsci_ast.esm_types.EsmFile`, or an already-flattened
        :class:`~earthsci_ast.flatten.FlattenedSystem`. The last two are
        rejected when ``pushdown_rewrite=True`` — the rewrite needs the raw
        authored document, before the typed parse.
    tspan:
        ``(t_start, t_end)``, the integration interval.
    p:
        Parameter bindings, keyed by either the dot-namespaced name
        (``"Chem.k1"``) or the bare name (``"k1"``). A key naming no single
        parameter is an error here, not a silently unperturbed run
        (esm-spec §6.6.2).
    u0:
        Initial state, keyed the same way. Falls back to each variable's ``ic``
        equation, then its declared default.
    providers:
        ``{"<ModelPath>.<param>": provider}`` — the loaded-data injection seam,
        keyed by the CONSUMING parameter's flattened name, the only spelling
        that names one loaded field and every one (a source declares no
        variables of its own, esm-spec §8.5). A provider is an EarthSciIO
        ``Provider`` (``materialize()`` / ``refresh_times()``), a callable
        ``(t) -> array``, or an object exposing ``sample(t)``. CONST providers
        are materialized once here; a gated provider is DEFERRED and fetched
        pre-sliced after value-invention; a DISCRETE provider is re-sampled per
        cadence segment during :func:`solve`.
    model_name:
        Which model to build when the document holds several.
    metaparameters:
        Closes the document's open metaparameters at load. A loader that
        declares its own ``extent`` closes one from the DATA instead, and a
        caller binding that contradicts the discovered value is an error.
    base_path:
        Directory imports resolve against. Defaults to the input file's own
        directory.
    sample_time:
        The build-time clock a provider is sampled at. Defaults to ``tspan[0]``
        — the start of the run is the moment the build describes.
    const_arrays:
        Extra caller-supplied arrays merged into the build registry.
    const_array_boundaries:
        Axis policies for fixed arrays, keyed by their variable names. Each
        axis accepts `"periodic"`, `"clamp"`, or `"error"` (the default).
    cse:
        Share common subexpressions when lambdifying the rhs / algebraic /
        observed functions. Applies to ``compiler="sympy"`` and to NO other
        compiler — it names SymPy's own CSE pass, and the vectorized NumPy
        compilers have no lambdification to share subexpressions across.
        ``True`` is the production setting; ``False`` bypasses the pass for
        diagnostic comparisons. Compiles for each setting are cached separately
        on the flattened system.
    callback:
        The EsmProblem's :class:`CallbackSet`. A ``callback`` passed to
        :func:`solve` REPLACES this set entirely (§2.5.4).
    loader_provider, provider_factory:
        The data-loader seams (RFC pure-io-data-loaders §4.3), consulted only
        when the flattened system has ``loader_fields``.
    inspect:
        Optional :class:`~earthsci_ast.simulation_array.BuildInspection`
        observability sink, filled with the build-time products. Build
        observability is an extension seam, not stable API (API_SPEC §5.8).
    pushdown_rewrite:
        Opt into the projection-pushdown desugar on the raw authored document.
        The same switch as the ``projection_pushdown`` pass of ``passes``.
    compiler:
        WHICH strategy builds the right-hand side, over §5.8's closed
        vocabulary — ``"native"``, ``"interpreter"``, ``"xla"``, ``"mtk"``,
        ``"sympy"``, ``"jax"``. ``None`` means ``"native"``, and the default is STRICT.

        * ``"native"`` — whole-box vectorized NumPy for EVERY document, scalar
          ones included. A rule the vectorized tiers cannot express is a BUILD
          error naming the rule and the deepest decline reason
          (``compiler_refused_rule``), never a quiet demotion to the per-cell
          tree walk. Construction evaluates the const-geometry hoist, the
          right-hand side once at ``(u0, p, t0)``, and the output-time observed
          pass once, so the refusal is a construction error wherever the
          per-cell walk would have been reached (esm-libraries-spec §2.5.10).
          ``native`` covers the whole evaluable core: the only documents it may
          refuse are those carrying a construct outside its scope — events,
          implicit equations and SDE noise (``unsupported_construct``) and a
          spatial operator with no discretization rule
          (``unlowered_operator``, refused under every compiler). The
          conformance tiers hold Julia and Rust ``native`` to that for every
          fixture; this binding is exempt, and its ``native`` gaps are
          recorded there as named exclusions.
        * ``"interpreter"`` — the reference: every fast tier off, the per-cell
          ``faq`` evaluator for every aggregate, source codegen and the
          shape-inference interval hull off. No performance promise of any
          kind; it exists to check the others, and it is bit-identical to
          ``"native"`` on every document both run.
        * ``"sympy"`` — the lambdified SymPy SCALAR right-hand side. Refuses an
          array document (an array op anywhere, or a resolvable declared
          ``shape``) and an algebraic constraint it cannot solve. ``cse``
          applies to this compiler and no other.
        * ``"jax"`` — the whole document lowered to typed array operations and
          compiled with JAX. Needs the ``jax`` extra, Python 3.12 and JAX's
          64-bit mode (``compiler_unavailable`` otherwise). Strict: a rule it
          cannot lower is ``compiler_refused_rule`` at construction, and nothing
          runs on NumPy instead.
        * ``"xla"`` / ``"mtk"`` — in the vocabulary, not provided here:
          ``compiler_unavailable``, never answered by building something else.

        The cadence-segmented loader and discrete-provider mechanics are
        INTERNAL to both ``native`` and ``interpreter``: a document whose
        forcing refreshes still rebuilds per segment, with that compiler's
        tiers. What the compiler names is how a rule is evaluated, not how
        often.
    strip:
        The construct classes construction removes and hands back instead of
        refusing (API_SPEC §5.8, "Strip and expose"): ``"continuous_events"``,
        ``"discrete_events"``, ``"parameter_updates"``, ``"algebraic"``. Empty,
        the default, changes nothing. Read what was removed with
        :func:`~earthsci_ast.strip.stripped`; :func:`solve` and :func:`init`
        refuse a Problem anything was removed from. ``"native"``,
        ``"interpreter"`` and ``"jax"`` only; the input must be a path, a ``dict``
        or an ``EsmFile``.
    passes:
        Switch optimization passes on or off for this build (esm-libraries-spec
        §2.5.14): a mapping of pass name to bool, or the text
        ``"projection_pushdown=on"``. This binding implements the document
        passes (:func:`~earthsci_ast.passes.optimization_passes`) and no backend
        pass; an unknown name is refused. ``prob.compiler_report.passes`` says
        which ran.
    runtime_array_parameters:
        The shaped parameters whose values are inputs of the compiled programs
        (API_SPEC §5.8), so that :func:`remake` or another forcing set changes
        them without compiling: ``True`` for every one with a value and no
        ``update``, or the flattened names of some. With ``False``, the default,
        all are part of the program. Only ``"jax"`` provides it.

    Raises
    ------
    UnsupportedDimensionalityError
        If the flattened system still has a spatial independent variable — a
        spatial operator that was never discretized into an ``faq`` stencil
        (esm-spec §4.7.6.12). Discretized PDEs fold the spatial axis into array
        dimensions, leaving ``independent_variables == ["t"]``, and build
        normally.
    UnknownParameterError, AmbiguousParameterError
        If a ``p`` key names no single parameter.
    SimulationError
        If the compile fails. A compile error is an error, not a return code:
        :class:`~earthsci_ast.simulation_common.ReturnCode` describes RUNS.
    CompilerUnknownError, CompilerUnavailableError, CompilerRefusedRuleError
        The three ways naming a ``compiler`` fails (esm-spec §9.6.6). All are
        :class:`~earthsci_ast.errors.SimulationError` subclasses carrying the
        registry code on ``.code``.
    """
    chosen_compiler = resolve_compiler(compiler)
    switches = pass_switches(passes)
    pushdown_rewrite = resolve_pushdown_switch(pushdown_rewrite, switches)
    power_lowering = switches.get("power_lowering", True)
    simplification = switches.get("simplification", True)
    array_parameters = _array_parameter_option(runtime_array_parameters, chosen_compiler)
    classes = _strip.strip_classes(strip)
    if classes:
        return _strip_and_build(
            classes,
            chosen_compiler,
            input,
            tspan,
            p=p,
            u0=u0,
            providers=providers,
            model_name=model_name,
            metaparameters=metaparameters,
            base_path=base_path,
            sample_time=sample_time,
            const_arrays=const_arrays,
            const_array_boundaries=const_array_boundaries,
            cse=cse,
            callback=callback,
            loader_provider=loader_provider,
            provider_factory=provider_factory,
            inspect=inspect,
            pushdown_rewrite=pushdown_rewrite,
            compiler=compiler,
            passes=passes,
            runtime_array_parameters=array_parameters,
        )
    policy = CompilerPolicy(
        compiler=chosen_compiler,
        strict=chosen_compiler == "native",
        every_tier_off=chosen_compiler == "interpreter",
        runtime_array_parameters=array_parameters,
    )
    with use_policy(policy), phase_scope("construction"):
        return _esm_problem_under(
            policy,
            input,
            tspan,
            p=p,
            u0=u0,
            providers=providers,
            model_name=model_name,
            metaparameters=metaparameters,
            base_path=base_path,
            sample_time=sample_time,
            const_arrays=const_arrays,
            const_array_boundaries=const_array_boundaries,
            cse=cse,
            callback=callback,
            loader_provider=loader_provider,
            provider_factory=provider_factory,
            inspect=inspect,
            pushdown_rewrite=pushdown_rewrite,
            power_lowering=power_lowering,
            simplification=simplification,
        )


def _array_parameter_option(wanted: bool | Collection[str], compiler: str) -> bool | frozenset[str]:
    """``runtime_array_parameters`` as a build keeps it."""
    if isinstance(wanted, str):
        raise TypeError("`runtime_array_parameters` is a bool or a collection of names")
    if wanted is not False and compiler != "jax":
        raise CompilerUnavailableError(
            compiler, "`runtime_array_parameters` needs compiler='jax' (API_SPEC §5.8)"
        )
    return wanted if isinstance(wanted, bool) else frozenset(wanted)


def _strip_and_build(classes: list[str], chosen: str, input: Any, tspan, **kw) -> EsmProblem:
    """:func:`esm_problem` with ``strip`` non-empty (API_SPEC §5.8): load the
    document (its ``{ref}`` mounts resolved, as Julia and Rust strip it), remove
    the classes' constructs, build what remains, and keep what was removed."""
    if chosen not in ("native", "interpreter", "jax"):
        raise CompilerUnavailableError(
            chosen, "`strip` serves the native, interpreter and jax compilers (API_SPEC §5.8)"
        )
    t0 = float(kw["sample_time"]) if kw.get("sample_time") is not None else float(tspan[0])
    metaparameters, _ = _discover_loader_extents(
        kw.get("providers"), {}, kw.get("metaparameters"), t0
    )
    base_path = kw.get("base_path")
    if isinstance(input, EsmFile):
        file = input
    elif isinstance(input, dict):
        file = load_document(input, metaparameters=metaparameters, base_path=base_path)
    elif isinstance(input, (str, os.PathLike)):
        path = os.fspath(input)
        file = load_path(path, metaparameters=metaparameters, base_path=base_path)
        if base_path is None:
            kw["base_path"] = os.path.dirname(os.path.abspath(path))
    else:
        raise TypeError("`strip` needs a document: a path, a dict or an EsmFile")
    doc, sobj, flat = _strip.strip_document(file, classes)
    kw["metaparameters"] = metaparameters
    if kw.get("pushdown_rewrite"):
        # The pushdown rewrite reads the document as JSON.
        from .serialize import _serialize_esm_file

        doc = _serialize_esm_file(doc)
    caller_u0 = dict(kw.get("u0") or {})
    if "algebraic" in classes and caller_u0:
        # A `u0` entry of an algebraic unknown is a starting guess, never a
        # constraint (esm-spec §11.4.3, "Precedence"): with the algebraic
        # equations stripped the unknown leaves the state, and its entry is the
        # warm start `z0` reports, not a key the build refuses.
        alg = set(flat.algebraic_variables)

        def names_algebraic(key: str) -> bool:
            base = str(key).split("[", 1)[0]
            return base in alg or any(a.endswith("." + base) for a in alg)

        kw["u0"] = {k: v for k, v in caller_u0.items() if not names_algebraic(k)}
    token = _strip.STRIP_TAKEN.set(tuple(classes))
    try:
        prob = esm_problem(doc, tspan, **kw)
    finally:
        _strip.STRIP_TAKEN.reset(token)
    if "initialization" in classes:
        member = getattr(prob.build, "init_stripped", None) or getattr(
            getattr(prob.segment_seed, "build", None), "init_stripped", None
        )
        if member:
            sobj.initialization = member
    if "algebraic" in classes:
        params = {
            k: float(v.default)
            for k, v in flat.parameters.items()
            if isinstance(getattr(v, "default", None), (int, float))
            and not isinstance(v.default, bool)
        }
        for k, v in (kw.get("p") or {}).items():
            if k in params:
                params[k] = float(v)
        _strip.collect_algebraic(flat, sobj, float(tspan[0]), params, caller_u0)
    prob.stripped = sobj
    return prob


def _esm_problem_under(
    policy: CompilerPolicy,
    input: Any,
    tspan: tuple[float, float],
    *,
    p: dict[str, float] | None = None,
    u0: dict[str, float] | None = None,
    providers: dict[str, Any] | None = None,
    model_name: str | None = None,
    metaparameters: dict[str, int] | None = None,
    base_path: str | None = None,
    sample_time: float | None = None,
    const_arrays: dict[str, Any] | None = None,
    const_array_boundaries: Mapping[str, Sequence[str]] | None = None,
    cse: bool = True,
    callback: Any = None,
    loader_provider: LoaderProvider | None = None,
    provider_factory: Callable | None = None,
    inspect: BuildInspection | None = None,
    pushdown_rewrite: bool = False,
    power_lowering: bool = True,
    simplification: bool = True,
) -> EsmProblem:
    """The body of :func:`esm_problem`, with the compiler already resolved and
    its policy already installed. Split out so that every ``return`` and every
    raise inside the pipeline is inside the policy's scope without indenting the
    whole function under a ``with``."""
    p = dict(p or {})
    u0 = dict(u0 or {})
    if const_array_boundaries:
        for name, axes in const_array_boundaries.items():
            if isinstance(axes, str) or any(
                axis not in ("periodic", "clamp", "error") for axis in axes
            ):
                raise ValueError(f"invalid const-array boundary policies for {name!r}: {axes!r}")
        const_array_boundaries = {
            name: tuple(axes) for name, axes in const_array_boundaries.items()
        }
    tspan = (float(tspan[0]), float(tspan[1]))
    t0 = float(sample_time) if sample_time is not None else float(tspan[0])

    doc_for_record: dict | None = None
    pd_gates: dict[str, dict] = {}
    pd_coupling: list[tuple[str, str]] = []
    raw = None
    # What each document pass did; a pass that does not run is reported so.
    policy.report.passes = document_pass_records({})

    # ---- extent discovery: a loader that measures its OWN record count ------
    # FIRST, ahead of the rewrite, because a discovered extent CLOSES a
    # metaparameter and every resolution below binds metaparameters at the
    # loader API (esm-spec §9.7.6 site 4). This is the Julia ordering
    # (`simulate.jl` prepare). Runs unconditionally: even when the input is
    # already typed (nothing left to size) the agreement and caller-contradiction
    # checks are still the loader's contract.
    closed_metaparameters, discovered = _discover_loader_extents(providers, {}, metaparameters, t0)

    if pushdown_rewrite:
        raw, derived_base = _raw_document(input)
        if raw is None:
            raise SimulationError(
                "esm_problem: pushdown_rewrite=True needs a path or a native dict "
                "input — a typed EsmFile/FlattenedSystem is already past the "
                "rewrite point (the raw-dict record would not survive the "
                "typed parse; see pushdown_rewrite.py)"
            )
        base_path = base_path or derived_base
        # Read the esm-2.3 spellings first (esm-spec §9.6.12): the import-edge
        # test below and the recogniser look for the esm-2.4.0 field names.
        raw = wire_old_spellings(raw)
        # §9.7 imports resolve BEFORE the recogniser looks. `desugar_pushdown`
        # expands `apply_operator` references to find the containment
        # predicate, but it can only expand what is IN SCOPE — and an import edge
        # puts the library's templates and index sets in scope at LOAD, which has
        # not happened yet on this raw-dict path. Skipping this makes a document
        # that factors its binning body through an imported library fail
        # detection silently and fetch every provider-backed array whole.
        if _has_template_import_edge(raw):
            resolved = resolve_template_machinery(
                raw, base_path or os.getcwd(), closed_metaparameters
            )
            if resolved is not None:
                raw = resolved
        rewritten = _desugar_pushdown_for_build(
            raw, model_name, base_path=base_path, metaparameters=closed_metaparameters
        )
        policy.report.passes = document_pass_records(
            {"projection_pushdown": int(rewritten is not raw)}
        )
        if rewritten is not raw:  # the pattern matched
            pd_gates = _pushdown_provider_gates(rewritten, providers)
            pd_coupling = _pushdown_coupling_pairs(rewritten)
        doc_for_record = rewritten

    # A discovered extent and a record-derived gate are mutually exclusive: a
    # gated slab's extent belongs to the gating set, which value-invention has
    # not materialised yet. (`_discover_loader_extents` catches the provider's
    # OWN declared gate; this catches the gate the rewrite record derives, which
    # only exists now.)
    for k in sorted(discovered):
        if k in pd_gates:
            raise SimulationError(
                f"esm_problem: provider '{k}' both GATES on a derived index set and "
                "declares an extent metaparameter; a gated slab's extent is the "
                "gating set's, not a discovered one"
            )

    # ---- resolve the input carrier to a flattened system -------------------
    # A document loaded here is this build's own and nothing edits its trees, so
    # its equal subexpressions are one object.
    with sharing_expressions():
        if pushdown_rewrite:
            file = load_document(
                rewritten, metaparameters=closed_metaparameters, base_path=base_path
            )
        elif isinstance(input, FlattenedSystem):
            file = None
        elif isinstance(input, EsmFile):
            file = input
        elif isinstance(input, dict):
            file = load_document(input, metaparameters=closed_metaparameters, base_path=base_path)
        else:
            file = load_path(input, metaparameters=closed_metaparameters)

    if file is not None:
        _refuse_ic_in_reaction_system(file)
        _refuse_unregistered_callback_reads(file)
        _refuse_reference_integrity_errors(file, base_path)

    # The composed system's count (esm-spec §4.9.4 layer 2) runs below, after
    # the refusals that name a defect more precisely than a count can.
    if isinstance(input, FlattenedSystem):
        flat = input
    else:
        # The flattened trees are this build's own too, and keep the sharing.
        with sharing_expressions():
            flat = _flatten_composed(file, ".", None)
    # esm-spec §4.7.6.12: an ODE backend MUST reject a system with a surviving
    # spatial dimension. A spatial independent variable means an unlowered
    # spatial operator reached the build, so this surfaces the uniform
    # `unlowered_operator` code at the one front door.
    if len(flat.independent_variables) > 1:
        spatial = [v for v in flat.independent_variables if v != "t"]
        # esm-spec §9.6.6: name the first unresolved call of a defined operator
        # and its definitions in scope (or that it is a placeholder), as the
        # walk below would.
        detail = ""
        try:
            _assert_no_unlowered_operator(flat)
        except UnreachableSpatialOperatorError as e:
            if e.explanation:
                detail = f" The first unresolved call is of '{e.op}' ({e.explanation})."
        except Exception:  # noqa: BLE001 — the dimensionality error is the one raised
            pass
        raise UnsupportedDimensionalityError(
            f"unlowered_operator: esm_problem builds systems whose only "
            f"independent variable is time (['t']), but the flattened system "
            f"still has spatial independent variables {spatial} — a spatial "
            f"operator that was not discretized.{detail} Apply the discretization "
            f"template (an `operators` `match` rewrite) that lowers "
            f"it to a `faq` stencil, then build; discretized "
            f"PDEs run natively here."
        )

    # esm-spec §9.6.3 constraint 6 — the REWRITE-TARGET OPERATOR GATE, run here
    # as the spec words it: "before a component is EVALUATED or COMPILED for
    # simulation, its expression trees are WALKED". A whole-tree walk, not a
    # reachability check.
    _assert_no_unlowered_operator(flat)

    # esm-spec §9.6.11: a template applied elementwise over an array argument
    # (an array bound to a parameter the body reads as a scalar) is lifted to a
    # per-cell `faq` here, after flatten, so an array a coupling feeds into a
    # parameter the component declared scalar is seen too.
    flat = lift_elementwise_applications(normalize_indexed_definitions(flat))
    compile_cache_owner = input if isinstance(input, FlattenedSystem) else None

    # Check the composed equations before the document passes rewrite their
    # left-hand sides. A rewrite can turn an unanalysable index into a literal
    # or a simple shift, changing which array regions the check can see.
    # Keep the finding deferred so the more specific refusals still come first.
    # A stripped document has already been checked before equations were removed.
    balance_error = None
    if file is not None and not _strip.STRIP_TAKEN.get():
        try:
            with sharing_expressions():
                _check_flat_balance(flat)
        except EquationCountMismatchError as e:
            balance_error = e

    # Lift first so both the expansion provenance and the sharing of any
    # repeated base survive into the evaluator.
    if power_lowering or simplification:
        if compile_cache_owner is not None:
            # The caller can edit its flat system between builds. Copy the
            # current fields without carrying over cached compilation products.
            flat = copy.deepcopy(replace(flat, _infer_shapes_cache=None))
        counts = {r.name: r.fired for r in policy.report.passes if r.ran}
        # The document passes in registry order (esm-libraries-spec §2.5.14).
        if power_lowering:
            counts["power_lowering"] = lower_flattened(flat)
        if simplification:
            counts["simplification"] = simplify_flattened(flat)
        policy.report.passes = document_pass_records(counts)

    # esm-spec §9.6.6 `unsupported_construct`: neither evaluator runs a discrete
    # event or solves an implicit equation, so refuse both here, for every route,
    # rather than build a model that silently runs without them.
    _refuse_unsupported_constructs(flat, file)

    # CONFORMANCE_SPEC §5.18.2: a binary32 declaration this evaluator does not
    # honour is refused, never evaluated in binary64.
    if policy.compiler == "jax":
        check_precisions(flat)
    else:
        _refuse_unhonoured_float32(flat)

    # A declared shape over an undeclared index set, on a state nothing sizes.
    _assert_shaped_states_have_extent(flat)

    # esm-spec §6.3.1: an equation never defines a parameter. A document that
    # tries is refused by name on every carrier (a caller-flattened system never
    # passed through `validate`), never built with the equation dropped.
    _refuse_parameter_definition(flat)

    # esm-spec §4.3.1: a shaped variable read by bare name in a `faq` body or
    # filter, on the EXPANDED system (a bare name a template binding delivered
    # included). Built anyway, the whole-box tiers let numpy broadcasting decide
    # which symbol its axis is (issue #441).
    _refuse_faq_bare_array_operands(flat)

    # One unknown carrying both a derivative equation and a bare-LHS one.
    _assert_no_doubly_defined_state(flat)

    # esm-spec §6.6.2 "Unrecognized override keys": a `p` key that names no
    # single parameter is an ERROR, raised at the one front door every pathway
    # routes through so the three executing bindings agree. Ignoring it silently
    # leaves every parameter at its default, so the author's binding does
    # nothing and the run still reports a verdict: a wrong answer, not a
    # missing one.
    # ...but resolve the merged-away spellings FIRST. An `operator_compose`
    # renaming match DELETES the name it consumed (esm-libraries-spec §4.7.1
    # step 4) and rewrites every equation off it -- a caller still holding
    # `"Sink.O3"` is addressing a state that moved, and the key check would
    # report it as merely unknown (issue #230). `u0` rides along: it is the same
    # kind of key against the same renames, on the state side.
    renames = dict(flat.metadata.merged_variable_renames)
    p = resolve_merged_renames(renames, p)
    u0 = resolve_merged_renames(renames, u0)

    check_parameter_override_keys(flat.parameters, p, flat_namespace_scope(flat))

    # ---- provider injection: eager CONST materialization; gated deferral ----
    merged: dict[str, Any] = {
        str(k): np.asarray(v, dtype=float) for k, v in (const_arrays or {}).items()
    }
    gated: dict[str, Any] = {}
    discrete_providers: dict[str, Any] = {}
    for rawk, prov in (providers or {}).items():
        k = str(rawk)
        if k in discovered:
            # Already materialized by the extent-discovery pre-pass; a loader
            # that declares its own extent is never sampled twice.
            merged[k] = discovered.pop(k)
        elif k in pd_gates:
            # Record-derived gate (the rewrite's own metadata.x_esd.pushdown):
            # defer — value-invention must derive the gating set's members
            # before the rows to fetch are known.
            gated[k] = (prov, pd_gates[k])
        elif getattr(prov, "gate_spec", None) is not None:
            # Provider-declared gate (the fallback protocol, mirroring Julia's
            # provider_gate_spec) — also deferred.
            gated[k] = (prov, prov.gate_spec)
        elif _provider_is_discrete(prov):
            # A time-varying provider cannot be materialized at build: its whole
            # point is that it changes during the run. It is re-sampled at each
            # cadence boundary by the segmented pathway.
            discrete_providers[k] = prov
        else:
            merged[k] = np.asarray(_provider_sample_field(prov, t0), dtype=float)

    # ---- caller keys for a shaped or data-fed parameter (esm-spec §6.6.2) ----
    merged = canonicalize_const_array_keys(
        merged,
        _parameters_bound_to_arrays(flat),
        {*flat.state_variables, *flat.parameters, *flat.observed_variables},
        flat_namespace_scope(flat),
    )
    # A DISCRETE provider's key is spelled the same way (esm-spec §6.6.2): the
    # bare `F` designates the data-fed `H.F`. The segmented engine binds each
    # provider's samples under its key, so a key left bare bound nothing the
    # equations read, and the run took the parameter's default instead.
    discrete_keys_as_passed = set(discrete_providers)
    discrete_providers = _canonicalize_provider_keys(flat, discrete_providers)
    if providers:
        # The Problem keeps the canonical keys too: `solve` re-samples the
        # discrete providers from it on every run after the first.
        providers = {
            **{str(k): v for k, v in providers.items() if str(k) not in discrete_keys_as_passed},
            **discrete_providers,
        }

    # esm-spec §11.4.2 / esm-libraries-spec §2.5.2: an `ic` reads its data at the
    # run's start, not at `sample_time`. When the two differ, the one-shot build
    # gets the materialize-once providers the `ic`s read sampled again at
    # tspan[0] for its `ic` evaluation only; the Problem's forcing keeps the
    # `sample_time` samples.
    ic_sampler = _ic_start_samples(
        flat, providers, merged, {*discrete_providers, *gated}, tspan[0], t0
    )

    # esm-spec §11.4.2: an `ic` right-hand side that reads a state, directly or
    # through observeds, is refused here, at construction and ahead of every
    # engine, so the refusal does not depend on which machinery builds the
    # Problem. A name bound by data is a value, not a definition to follow.
    _data_keys = [*merged, *discrete_providers, *gated]
    refuse_ic_reads_state(flat, bound=lambda name: _binds(name, _data_keys))

    # esm-spec §4.9.4 layer 2.
    if balance_error is not None:
        raise _unbalanced(balance_error.detail) from balance_error

    # esm-spec §6.3.1: an array defined in pieces becomes the one definition
    # they make up, and the array of an indexed derivative's right-hand side is
    # read at the cell, so no engine below meets either.
    try:
        flat = read_arrays_at_cells(combine_piecewise_definitions(flat))
    except EquationCountMismatchError as e:
        raise _unbalanced(e.detail) from e

    # esm-spec §4.3.1: an array in a `faq` body is read at the cell, or refused.
    flat = read_body_arrays(flat)

    # ---- data-fed parameters: refuse one with nothing bound (§9.6.6) -------
    # Before the engine is chosen and before anything is compiled, so the answer
    # is the same under every `compiler` — this asks whether the DOCUMENT's
    # inputs are bound, not what a compiler can lower (CONFORMANCE_SPEC §5.46).
    deferred_feeds = _refuse_unbound_data_feeds(
        flat,
        p,
        merged,
        gated,
        discrete_providers,
        loader_provider=loader_provider,
        provider_factory=provider_factory,
    )
    # A parameter the caller PINNED is no longer fed by data for this build, so
    # it leaves the loader machinery entirely: with the field still listed,
    # `_segmenting_engine` sent the document down the cadence-segmented path to
    # fetch a source nothing was going to read, and the pin never reached a
    # right-hand side. The copy is shallow and is taken only when a pin actually
    # removes a field, so the ordinary path keeps the caller's own object (and
    # its compile cache).
    pinned_feeds = [f for f in flat.loader_fields if _binds(f.name, p)]
    if pinned_feeds:
        flat = copy.copy(flat)
        flat.loader_fields = [f for f in flat.loader_fields if f not in pinned_feeds]

    # ---- pushdown-path name aliasing (same objects, no copies) ----
    if pushdown_rewrite:
        all_var_names = (
            list(flat.state_variables) + list(flat.parameters) + list(flat.observed_variables)
        )
        _inject_pushdown_aliases(merged, all_var_names, pd_coupling)

    # ---- the engine, and the compile ----------------------------------------
    # WHICH machinery runs is the compiler's (the caller's); how OFTEN it runs
    # is the document's. `_segmenting_engine` answers only the second question.
    # The document's own data sources are read only through a loader seam the
    # caller registers. With none, a data-fed parameter takes its declared
    # `default` like any other parameter (and one with no default is refused
    # as missing data), exactly as in Julia and Rust.
    loader_seam = loader_provider is not None or provider_factory is not None
    if policy.compiler == "sympy":
        _refuse_array_document_under_sympy(flat)
        _refuse_bound_data_under_sympy(flat, discrete_providers, merged, gated, loader_seam)
        engine = "scalar"
    else:
        engine = _segmenting_engine(flat, discrete_providers, merged, gated, loader_seam)
    static_cache: dict[str, Any] = {}
    segment_seed: Any = None
    build: _NumpyRhsBuild | None = None
    scalar_build: _ScalarRhsBuild | None = None
    scalar_build_error: Exception | None = None
    if engine == "array":
        build = single_build(policy.compiler)(
            flat,
            p,
            u0,
            loader_arrays=merged,
            gated_providers=gated,
            sample_time=t0,
            build_only=True,
            start_time=tspan[0],
            ic_start_samples=ic_sampler,
            const_array_boundaries=const_array_boundaries,
        )
        if inspect is not None:
            _fill_build_inspection(inspect, flat, build, t0, loader_arrays=merged)
    elif engine == "scalar" and not flat.state_variables:
        # A document with no ODE states is a pure BUILD: its whole content is
        # the observed graph, which is exactly what `observed_field` reads back.
        # Materialize it through the NumPy interpreter — the same build the
        # pre-EsmProblem `prepare` did for exactly these documents.
        build = single_build(policy.compiler)(
            flat,
            p,
            u0,
            loader_arrays=merged,
            gated_providers=gated,
            sample_time=t0,
            build_only=True,
            start_time=tspan[0],
            ic_start_samples=ic_sampler,
            const_array_boundaries=const_array_boundaries,
        )
        if inspect is not None:
            _fill_build_inspection(inspect, flat, build, t0, loader_arrays=merged)
        # `solve` samples the observed bodies over tspan through the SymPy
        # pathway, so compile that too — but this document has no ODE right-hand
        # side for the compile to PRODUCE (`_build_scalar_rhs` answers such a
        # system with `rhs_function=None`), and the build product it hands back
        # is the interpreter build above. SymPy lowering is narrower than the
        # interpreter's — no `false`, no IEEE division by a literal zero, no
        # boolean-valued body in an arithmetic position — and Julia and Rust
        # evaluate all three, so refusing the document here would make this
        # binding alone decline a model the other two run, and would take
        # `observed_field` (API_SPEC §5.8, stable API for exactly these
        # state-free documents) with it.
        #
        # What the failure must not do is VANISH. It is kept on the problem, and
        # the calls that really do need the SymPy tier — `solve`, `init` —
        # surface it with this cause attached instead of meeting it again blind.
        try:
            scalar_build = _build_scalar_rhs(
                flat, p, u0, cse=cse, t0=tspan[0], compile_cache_owner=compile_cache_owner
            )
        except Exception as exc:  # noqa: BLE001 — recorded below, raised by solve()
            if getattr(exc, "code", None) is not None:
                # A DIAGNOSTIC this binding chose to emit — an unbalanced system,
                # an unsupported construct, an unlowerable operator. Those are
                # refusals about the DOCUMENT and are fatal wherever they are
                # raised; only an accident of SymPy lowering is tolerated here.
                raise
            scalar_build = None
            scalar_build_error = exc
    elif engine == "scalar":
        scalar_build = _build_scalar_rhs(
            flat, p, u0, cse=cse, t0=tspan[0], compile_cache_owner=compile_cache_owner
        )
    # The loader- and discrete-provider engines rebuild the right-hand side at
    # every cadence boundary — a refreshed forcing changes the const-hoisted
    # geometry the build folds in — so their compile belongs to the segment, not
    # to construction. They keep the provider objects instead, and construction
    # builds the FIRST segment below so the compiler still has something to
    # refuse here rather than inside a run.

    # esm-libraries-spec §2.5.10: the compiler's refusal "covers every
    # evaluation the compiler performs for the Problem, not the right-hand side
    # alone", and "a binding whose ladder decides at evaluation time rather than
    # at build time MUST exercise every such evaluation at construction". The
    # Python ladder decides per aggregate, per call — so construction runs the
    # two evaluations the build itself does not: one right-hand side at
    # (u0, p, t0), and the output-time observed pass at t0. The const-geometry
    # hoist and the static observeds ran inside `_build_numpy_rhs` above, which
    # is where the census found six sevenths of this binding's per-cell landings.
    if build is not None:
        exercise_every_evaluation(flat, build, t0)
    elif engine in ("loaders", "discrete_providers"):
        # esm-libraries-spec §2.5.10 lists "the per-segment seed" among the
        # evaluations the compiler covers. A segmented engine compiles nothing at
        # construction, so the seed IS its construction-time build: run segment 0
        # here, keep its loader-invariant products, and let `solve` start from
        # them instead of paying for them again.
        segment_seed, seed_failure = _seed_segmented_engine(
            flat,
            engine,
            p,
            u0,
            tspan,
            providers=providers,
            loader_provider=loader_provider,
            provider_factory=provider_factory,
            discrete_providers=discrete_providers,
            static_cache=static_cache,
            const_array_boundaries=const_array_boundaries,
        )
        # The seed is where the in-tree default provider actually opens the
        # source. A seed that failed means no array was loaded for the feeds it
        # was going to bind, which is the §9.6.6 condition (see
        # `_refuse_unloaded_data_feeds`).
        _refuse_unloaded_data_feeds(flat, segment_seed, deferred_feeds, seed_failure)

    return EsmProblem(
        flat=flat,
        tspan=tspan,
        p=p,
        u0=u0,
        compiler=policy.compiler,
        compiler_report=policy.report,
        engine=engine,
        build=build,
        scalar_build=scalar_build,
        scalar_build_error=scalar_build_error,
        const_arrays=merged,
        const_array_boundaries=dict(const_array_boundaries or {}),
        providers=dict(providers) if providers else None,
        gated_provider_keys=sorted(gated),
        doc=doc_for_record,
        # esm-spec §2.2: the document's own solver hints, taken from the TYPED
        # file, which every input carrier except a bare FlattenedSystem produces.
        solver=getattr(file, "solver", None),
        model_name=model_name,
        metaparameters=dict(closed_metaparameters),
        sample_time=t0,
        cse=cse,
        loader_provider=loader_provider,
        provider_factory=provider_factory,
        inspect=inspect,
        callbacks=CallbackSet(callback),
        static_cache=static_cache,
        segment_seed=segment_seed,
        runtime_array_parameters=policy.runtime_array_parameters,
    )


def _seed_segmented_engine(
    flat: FlattenedSystem,
    engine: str,
    p: dict[str, float],
    u0: dict[str, float],
    tspan: tuple[float, float],
    *,
    providers: dict[str, Any] | None,
    loader_provider: Any,
    provider_factory: Any,
    discrete_providers: dict[str, Any],
    static_cache: dict[str, Any],
    const_array_boundaries: Mapping[str, Sequence[str]] | None,
) -> tuple[Any, str | None]:
    """Build the first cadence segment at construction, for the compiler's sake.

    Returns ``(seed, failure)``: the seed, or ``None`` and a one-line description
    of why there is none, so a caller that has to refuse can say what actually
    went wrong rather than guess.

    Failures other than a compiler refusal are swallowed, for the same reason
    the one-shot probe swallows them: a segmented document has always been
    allowed to build here and fail at `solve` when a provider cannot be reached,
    and turning that into a build error would be a different change made by
    accident. Only the refusal the active compiler owes the caller travels out.
    """
    try:
        if engine == "loaders":
            seed = _simulate_with_loaders(
                flat,
                tspan,
                p,
                u0,
                DEFAULT_ALG,
                loader_provider=loader_provider,
                provider_factory=provider_factory,
                static_cache=static_cache,
                seed_only=True,
                const_array_boundaries=const_array_boundaries,
            )
            return seed, None
        seed = _simulate_with_discrete_providers(
            flat,
            tspan,
            p,
            u0,
            DEFAULT_ALG,
            DEFAULT_RELTOL,
            DEFAULT_ABSTOL,
            discrete_providers,
            static_cache=static_cache,
            seed_only=True,
            const_array_boundaries=const_array_boundaries,
        )
        if isinstance(seed, Solution):
            # The discrete driver reports a failure as a failed Solution rather
            # than raising; that is no seed, and handing it to `solve` as one
            # failed there on a missing attribute instead of on the cause.
            return None, seed.message
        return seed, None
    except CompilerRefusedRuleError:
        raise
    except UnsupportedConstructError:
        raise
    except MissingDataError:
        # A parameter with no value is a construction error (esm-spec §10.10).
        raise
    except Exception as exc:  # noqa: BLE001 — a non-refusal failure stays a run failure
        return None, f"{type(exc).__name__}: {exc}"


def _ic_start_samples(
    flat: FlattenedSystem,
    providers: dict[str, Any] | None,
    const_arrays: dict[str, Any],
    skip: set[str],
    start: float,
    sample_time: float,
) -> Callable[[set[str]], dict[str, np.ndarray]] | None:
    """A sampler of the materialize-once providers at the run's ``start``
    (esm-spec §11.4.2, esm-libraries-spec §2.5.2): given the names the build's
    start-of-run evaluation reads (:func:`ic_start_reads`), it samples the
    providers among them, keyed as ``const_arrays`` holds their
    ``sample_time`` samples. ``None`` when ``start`` is ``sample_time``, where
    those samples already are the start's. A provider nothing there reads is
    not sampled again, and neither is one in ``skip`` (the discrete and gated
    ones, which the construction sample does not hold)."""
    if start == sample_time or not providers:
        return None
    once = _canonicalize_provider_keys(
        flat, {str(k): v for k, v in providers.items() if str(k) not in skip}
    )

    def sample(read: set[str]) -> dict[str, np.ndarray]:
        return {
            k: np.asarray(_provider_sample_field(prov, start), dtype=float)
            for k, prov in once.items()
            if k in const_arrays and k in read
        }

    return sample


def _canonicalize_provider_keys(flat: FlattenedSystem, providers: dict[str, Any]) -> dict[str, Any]:
    """``providers`` re-keyed so each key that designates a shaped or data-fed
    parameter by a bare or partly qualified spelling (esm-spec §6.6.2) names its
    flattened parameter instead. A key that designates none stays as it is, as
    in :func:`canonicalize_const_array_keys`, whose resolution this reuses."""
    if not providers:
        return providers
    resolved = canonicalize_const_array_keys(
        {k: k for k in providers},
        _parameters_bound_to_arrays(flat),
        {*flat.state_variables, *flat.parameters, *flat.observed_variables},
        flat_namespace_scope(flat),
    )
    renamed = {key: orig for key, orig in resolved.items() if key != orig}
    claimed = set(renamed.values())
    out = {k: v for k, v in providers.items() if k not in claimed}
    out.update({key: providers[orig] for key, orig in renamed.items()})
    return out


def _parameters_bound_to_arrays(flat: FlattenedSystem) -> list[str]:
    """The parameters a caller may supply as an array: those with a shape, and the
    data-fed ones, whose sample may be 0-d."""
    names = {n for n, v in flat.parameters.items() if v.shape}
    names.update(n for n, _src in _data_fed_parameters(flat))
    return sorted(names)


def _data_fed_parameters(flat: FlattenedSystem) -> list[tuple[str, str]]:
    """Every data-fed parameter of ``flat``: ``(namespaced name, source key)``.

    Read from ``flat.parameters`` rather than from ``flat.loader_fields``,
    because the two differ in exactly the case this gate exists for: flatten
    SKIPS a parameter whose ``update.source`` names no declared source (see
    :func:`~earthsci_ast.flatten._data_source_fields`), and a parameter dropped
    there reaches the build looking like an ordinary one and runs at its
    ``default``. A source that does not resolve is not a source that is bound.
    """
    out: list[tuple[str, str]] = []
    for name, var in flat.parameters.items():
        update = getattr(var, "update", None)
        if update is None:
            continue
        for rule in update if isinstance(update, list) else [update]:
            if getattr(rule, "kind", None) != "data" or rule.from_source is None:
                continue
            out.append((str(name), str(rule.source)))
            break  # one parameter is fed by one source
    return out


def _binds(name: str, *registries: Iterable[str]) -> bool:
    """Does any key in ``registries`` bind the parameter ``name``?

    A key matches EXACTLY or as a whole-segment dotted suffix of the other
    spelling — the bare or partially qualified spelling esm-spec §6.6.2 admits
    for a ``p`` key (``k`` or ``Forcing.k`` for ``Top.Forcing.k``), which is also
    how a ``providers`` entry is spelled, and its reverse for a raw model whose
    names are bare while the caller qualifies the key. It never matches on the
    leaf alone: a key for ``Other.k`` does not bind ``Forcing.k``. A bare key is
    genuinely ambiguous between components and binds each; the override resolver
    reports that, and the direction it errs in only turns a refusal into a build
    the caller asked for.
    """
    return any(
        k == name or name.endswith(f".{k}") or str(k).endswith(f".{name}")
        for reg in registries
        for k in reg
    )


def _refuse_unbound_data_feeds(
    flat: FlattenedSystem,
    p: dict[str, float],
    merged: dict[str, Any],
    gated: dict[str, Any],
    discrete_providers: dict[str, Any],
    *,
    loader_provider: Any,
    provider_factory: Any,
) -> set[str]:
    """Refuse a data-fed parameter with nothing bound, and report the ones the
    in-tree default provider still owes (esm-spec §9.6.6, CONFORMANCE_SPEC §5.46).

    Four things count as bound, and the first three settle the question here:

    * a caller ``providers`` entry — already classified into ``merged`` (a CONST
      field materialised at construction), ``gated`` (deferred) or
      ``discrete_providers`` (re-sampled per segment);
    * a caller ``const_arrays`` entry, which is the same channel as ``merged``;
    * a caller ``p`` value, which is the documented escape hatch: pinning the
      parameter IS binding it, and it is how a data-fed document runs offline
      and how its own inline tests run at all (esm-spec §6.6
      ``parameter_overrides``);
    * a ``loader_provider`` / ``provider_factory`` seam, which serves EVERY
      loader field, so either one binds them all.

    What is left is a loader field the in-tree default provider will try to
    fetch. Whether it is bound depends on whether that fetch produces an array,
    which is not known until the construction-time seed runs — those names come
    back in the returned set, and :func:`_refuse_unloaded_data_feeds` answers for
    them once the seed has an answer. A parameter that is not even a loader field
    (its source resolves to nothing) has no fetch coming and is refused now.

    Returns the set of names left to the default provider.
    """
    feeds = _data_fed_parameters(flat)
    if not feeds:
        return set()
    if loader_provider is not None or provider_factory is not None:
        return set()
    loader_names = {f.name for f in flat.loader_fields}
    deferred: set[str] = set()
    for name, source in feeds:
        if _binds(name, merged, gated, discrete_providers, p):
            continue
        # A declared `default` is the parameter's value when no data is supplied
        # (esm-spec §6.3, user ruling 2026-09-29); one with neither a default
        # nor data is missing data (§10.10), refused by that name.
        var = flat.parameters.get(name)
        if var is not None and getattr(var, "default", None) is not None:
            continue
        if var is not None and name not in loader_names:
            raise MissingDataError(name, var)
        if name in loader_names:
            deferred.add(name)
            continue
        raise DataSourceUnboundError(
            name, source, "its `update.source` names no declared data source"
        )
    return deferred


def _refuse_unloaded_data_feeds(
    flat: FlattenedSystem, seed: Any, deferred: set[str], seed_failure: str | None = None
) -> None:
    """Refuse when the construction-time seed loaded no data for a deferred feed.

    The in-tree default provider is an attempt to bind, not a binding: it opens
    the URL the source declares, and when that URL is not there the parameter is
    as unbound as if no provider had been named. Before this, the failure was
    stashed on the problem as a ``Failure`` :class:`Solution` and ``solve``
    tripped over it with an ``AttributeError`` from inside the loader driver —
    an uncoded crash where the answer is a registered refusal.
    """
    if not deferred:
        return
    if seed is not None and getattr(seed, "retcode", None) is not ReturnCode.Failure:
        return
    name = sorted(deferred)[0]
    source = next((f.subkey for f in flat.loader_fields if f.name == name), "(unnamed)")
    detail = getattr(seed, "message", None) if seed is not None else None
    if detail is None and seed_failure is not None:
        detail = f"the construction-time seed failed ({seed_failure})"
    var = flat.parameters.get(name)
    if var is not None:
        # No default either (a defaulted feed never reaches `deferred`): the
        # parameter is missing data (esm-spec §10.10), refused by that name.
        raise MissingDataError(name, var, detail or "the source loaded no data")
    raise DataSourceUnboundError(name, source, detail or "the source loaded no data")


def _segmenting_engine(
    flat: FlattenedSystem,
    discrete_providers: dict[str, Any],
    merged: dict[str, Any],
    gated: dict[str, Any],
    loader_seam: bool = False,
) -> str:
    """How OFTEN the NumPy compilers rebuild — not WHICH machinery they use.

    ``compiler`` owns the choice of strategy, so nothing here asks whether the
    document is arrayed: esm-libraries-spec §2.5.10 forbids a binding switching
    strategy inside ``native`` on document content, so under ``native`` and
    ``interpreter`` alike a scalar document and a gridded one are built by the
    same vectorized NumPy machinery, and only the CADENCE differs.

    A DISCRETE provider means the forcing changes during the run, so the
    integration is segmented on its refresh boundaries. Injected arrays — a
    ``providers`` entry materialized at build, a caller ``const_arrays``, a
    deferred gated fetch — are already bound, so one build covers the whole
    span and takes precedence over the in-document data-loader seam (a document
    with both binds the injected arrays, as the pre-Problem entry points did).
    ``loader_fields`` read through a caller's loader seam (``loader_provider``
    or ``provider_factory``) mean cadence segmentation; with no seam the
    document's data sources are not read and its data-fed parameters take their
    declared defaults. Everything else is one build for the whole span.
    """
    if discrete_providers:
        return "discrete_providers"
    if merged or gated:
        return "array"
    if flat.loader_fields and loader_seam:
        return "loaders"
    return "array"


def _refuse_bound_data_under_sympy(
    flat: FlattenedSystem,
    discrete_providers: dict[str, Any],
    merged: dict[str, Any],
    gated: dict[str, Any],
    loader_seam: bool = False,
) -> None:
    """``compiler="sympy"`` binds no data; a problem that carries some is refused.

    The lambdified scalar right-hand side reads parameters and nothing else: it
    has no seam for a ``providers`` entry, a caller ``const_arrays``, a gated
    fetch, or the document's own ``loader_fields``. Running such a problem would
    integrate against the parameters' defaults and report success, so it is
    refused at construction instead, naming the first unbound field.
    """
    for what, names in (
        ("a time-varying provider", discrete_providers),
        ("an injected array (a provider or const_arrays)", merged),
        ("a gated provider", gated),
        ("an in-document data loader", flat.loader_fields if loader_seam else []),
    ):
        if names:
            first = sorted(str(getattr(n, "name", n)) for n in names)[0]
            raise CompilerRefusedRuleError(
                "sympy",
                f"field {first}",
                f"it is bound by {what}, and this compiler lambdifies a scalar "
                "right-hand side with no seam for bound data",
                phase="construction",
            )


def _refuse_array_document_under_sympy(flat: FlattenedSystem) -> None:
    """``compiler="sympy"`` runs SCALAR documents; an array one is refused.

    §5.8 gives ``sympy`` one job — a lambdified SymPy scalar right-hand side —
    and array-ness is a property of the document, not of how the equation
    happens to be spelled: a DECLARED ``shape`` (esm-spec §6.3) says so even
    when the defining equation is a bare whole-array ``D(theta) ~ 1``, and an
    array op anywhere says so for every discretized PDE. Both are refused here,
    at construction, rather than lambdified into a scalar the caller would then
    read as the answer for a whole field.
    """
    if _declares_resolvable_shape(flat):
        shaped = sorted(
            n
            for varmap in (flat.state_variables, flat.observed_variables)
            for n, v in varmap.items()
            if getattr(v, "shape", None)
        )
        raise CompilerRefusedRuleError(
            "sympy",
            f"variable {shaped[0]}" if shaped else "the document",
            "it declares an array `shape`, and this compiler lambdifies a SCALAR "
            "right-hand side only",
            phase="construction",
        )
    for eq in flat.equations:
        if _has_array_op(eq.lhs) or _has_array_op(eq.rhs):
            raise CompilerRefusedRuleError(
                "sympy",
                rule_label(eq),
                "it carries an array op, and this compiler lambdifies a SCALAR "
                "right-hand side only",
                phase="construction",
            )


def exercise_every_evaluation(
    flat: FlattenedSystem,
    build: _NumpyRhsBuild,
    t0: float,
) -> None:
    """Run, at construction, the two evaluations the build itself does not.

    The Python ``faq`` ladder decides per aggregate AT EVALUATION TIME, so a
    build that only compiled would report a tier it had not reached and a strict
    ``native`` would refuse nothing. esm-libraries-spec §2.5.10 answers this
    directly: a binding whose ladder decides at evaluation time MUST exercise
    every evaluation at construction. Three of the four evaluations it names
    already happen above — the const-geometry hoist and the static observeds
    inside ``_build_numpy_rhs``, and the per-segment seed IS a build. These are
    the remaining two.

    A failure that is not a compiler refusal is swallowed: the probe's job is to
    surface the TIERS, and a document whose right-hand side cannot be evaluated
    at ``(u0, p, t0)`` — one still waiting for a provider, say — has always been
    allowed to build here and fail at ``solve``. Turning those into build errors
    would be a different change, made by accident.

    ``jax`` decides everything when it lowers, and runs its right-hand side once
    as it builds, so it leaves nothing to exercise.
    """
    if not isinstance(build, _NumpyRhsBuild):
        return
    try:
        with phase_scope("rhs"):
            build.rhs_function(float(t0), build.y0)
    except CompilerRefusedRuleError:
        raise
    except Exception:  # noqa: BLE001 — a non-refusal failure stays a run failure
        pass
    try:
        probe_output_time_observeds(flat, build, float(t0))
    except CompilerRefusedRuleError:
        raise
    except Exception:  # noqa: BLE001 — see above
        pass


def _declares_resolvable_shape(flat: FlattenedSystem) -> bool:
    """Does any variable DECLARE an array shape this document can resolve?

    esm-spec §6.3 makes ``shape`` — "the ordered list of index-set names the
    variable is arrayed over" — the authoritative statement of array-ness; it
    says nothing about how the defining equation happens to be spelled. Equation
    content alone therefore under-reports: a bare whole-array ``D(theta) ~ 1``
    over ``"shape": ["lev"]`` carries no ``index`` / ``faq``
    node anywhere, so :func:`_has_array_op` sees a scalar system and the state
    reaches the SymPy pathway with no cells at all (issue #231). The
    ``faq`` spelling of the SAME semantics routed to the array runtime,
    which made the choice of spelling — not the model — decide the answer.

    This mirrors ``_build_numpy_rhs``'s own declared-shape resolution (esm-spec
    §11), including its fallback: a shape is only counted when every axis
    RESOLVES against the document's ``index_sets`` registry to a concrete
    extent. An unresolvable shape (an axis naming no registry entry, or a
    ``derived`` set whose extent value-invention has not materialized yet) is
    exactly the case where the array build would fall back to usage inference
    and infer the same scalar, so routing on it would change the engine without
    changing the answer.

    All three §6.3 roles, because §6.3 gives them all the same ``shape`` field
    and privileges none. A shaped PARAMETER carrying inline array data (§6.3
    "Inline array data") is array-valued whatever its consumers look like, and
    the scalar pathway refuses to bind it. A shaped OBSERVED is array-valued for
    the same reason its state counterpart is, and ``_build_numpy_rhs`` resolves
    an observed's declared shape through this very resolver — so a declaration
    that routes a document here is a declaration the build then honours.

    Why an UNRESOLVABLE shape is safe to route to the scalar engine, closed
    rather than asserted. There are exactly three sources of extent in this
    binding, and none of them can give the array build cells this predicate does
    not see. (1) Declared shape: the array layout calls this same resolver with
    the same absent ``derived_extents``, so what it cannot resolve here it cannot
    resolve there either. (2) Usage inference (``infer_variable_shapes``) and
    (3) the pointwise lift (``lifted_shapes``) both read extents out of ``index``
    / ``faq`` nodes, and any document carrying one of those takes the array route
    on the array-op test regardless of what any shape resolves to. What is left —
    a shaped parameter whose inline array data the scalar tier cannot bind — the
    scalar tier REFUSES by name rather than binding a stand-in. So the two
    engines agree on such a document or one of them declines it; neither answers
    differently.
    """
    for varmap in (flat.state_variables, flat.parameters, flat.observed_variables):
        for var in varmap.values():
            declared = getattr(var, "shape", None)
            if not declared:
                continue
            resolved = _resolve_index_set_shape(list(declared), flat.index_sets)
            if resolved:
                return True
    return False


def _assert_shaped_states_have_extent(flat: FlattenedSystem) -> None:
    """Refuse a shaped state that names an undeclared index set and has no extent.

    esm-spec §6.3 makes a variable's ``shape`` a list of keys in the
    ``index_sets`` registry. A state whose declared shape names a set the
    registry does not hold, and which no equation indexes, has no extent from
    either source: the declaration cannot size it and usage inference gives it
    none. Building it anyway lays a field the document says is arrayed out as a
    single scalar slot. §9.7.10 allows such a name only until a grid is
    injected, and "a name still unresolved after injection remains an error at
    the build", so the build refuses it with the same code the ``ranges``
    ``from`` resolver uses. Julia's tree-walk refuses these states
    (``E_TREEWALK_UNDECLARED_INDEX_SET``) and Rust's array build does too.

    Two cases are deliberately left alone. A name the registry holds but cannot
    size yet (a ``derived`` set value invention materializes) is a declared set,
    not an undeclared one. A state its equations index over literal ranges gets
    its extent from them, which is how Julia builds it as well.
    """
    registry = flat.index_sets or {}
    inferred: dict[str, tuple[int, ...]] | None = None
    for name, var in flat.state_variables.items():
        declared = getattr(var, "shape", None)
        if not declared:
            continue
        undeclared = [axis for axis in declared if axis not in registry]
        if not undeclared:
            continue
        if inferred is None:
            inferred = infer_variable_shapes(flat)
            inferred.update(flat.lifted_shapes or {})
        if inferred.get(name):
            continue
        raise SimulationError(
            f"{E_REF_UNDECLARED_INDEX_SET}: state {name!r} declares shape "
            f"{list(declared)}, but index set(s) {undeclared} are not declared in "
            f"the document `index_sets` registry and no equation indexes the "
            f"state, so it has no extent; declare them, or inject the grid that "
            f"does (esm-spec §6.3, §9.7.10: a name still unresolved after "
            f"injection is an error at the build)"
        )


def _defined_lhs_name(lhs: Any) -> str | None:
    """The variable a left-hand side names — bare, ``index(...)``, under a time
    derivative, or any of these as the body of a ``faq`` (a parameter may have
    neither a definition nor dynamics) — or ``None`` for an ``ic`` or an
    expression LHS."""
    e = lhs
    while isinstance(e, ExprNode):
        if is_aggregate_op(e.op) and e.expr is not None:
            e = e.expr
        elif e.op == "index" and e.args:
            e = e.args[0]
        elif e.op == "D" and e.args and getattr(e, "wrt", None) in (None, "t"):
            e = e.args[0]
        else:
            return None
    return e if isinstance(e, str) else None


def _refuse_parameter_definition(flat: FlattenedSystem) -> None:
    """``equation_defines_parameter`` (esm-spec §6.3.1): an equation whose
    left-hand side names a parameter. A parameter's value comes from its
    default, an override, its update or a coupling; building with the equation
    dropped, or letting it override the parameter, answers for a model the
    document does not describe."""
    for eq in flat.equations:
        name = _defined_lhs_name(eq.lhs)
        if name is not None and name in flat.parameters:
            raise SimulationError(
                f"equation_defines_parameter: the equation "
                f"`{show_equation(eq.lhs, eq.rhs)}` defines "
                f"{name!r}, which is a parameter; an equation defines unknowns only "
                f"(esm-spec §6.3.1)"
            )


def _refuse_faq_bare_array_operands(flat: FlattenedSystem) -> None:
    """``faq_bare_array_operand`` (esm-spec §4.3.1, issue #441): a ``faq`` whose
    ``expr`` or ``filter`` reads a shaped variable by bare name. ``validate``
    reports it on the authored document from declared shapes; this is the same
    check on the flattened one, after template expansion, at the one front door,
    over declared AND inferred shapes (:func:`index_alignment.promoted_axes`), as Julia's build
    reads the shapes ``promote_downstream_shapes`` settled. An initial condition
    and an equation of the initialization system, where ``ic(w)`` is ``w``'s
    starting value, are checked as the other equations are."""
    from .classification import ic_as_values
    from .error_handling import FAQ_BARE_ARRAY_OPERAND
    from .index_alignment import (
        faq_bare_array_operand_message,
        faq_bare_array_operands,
        faq_bare_exempt_names,
        promoted_axes,
    )

    var_axes = promoted_axes(flat, include_anonymous=True)
    if not var_axes:
        return

    def check(lhs: Expr, rhs: Expr, read: Expr, axes_of: dict[str, tuple[str, ...]]) -> None:
        found = faq_bare_array_operands(read, axes_of)
        if found:
            raise SimulationError(
                f"{FAQ_BARE_ARRAY_OPERAND}: the equation `{show_equation(lhs, rhs)}`: "
                + faq_bare_array_operand_message(*found[0])
            )

    for eq in flat.equations:
        # A bare read of the variable an observed or recurrence definition
        # defines is a self-reference the recurrence / cycle rules own; one
        # defect, one report. A derivative's state is not exempt.
        defined = faq_bare_exempt_names(eq.lhs, free_variables(eq.lhs))
        check(eq.lhs, eq.rhs, eq.rhs, {n: a for n, a in var_axes.items() if n not in defined})
    for name, rhs in flat.field_ics:
        check(ExprNode(op="ic", args=[name]), rhs, rhs, var_axes)
    for eq in flat.initialization_equations:
        for side in (eq.lhs, eq.rhs):
            check(eq.lhs, eq.rhs, ic_as_values(side), var_axes)


def _assert_no_doubly_defined_state(flat: FlattenedSystem) -> None:
    """Refuse an unknown that carries BOTH a derivative equation and a bare-LHS one.

    esm-spec §4.9.4 counts unknowns against equations "whichever form the LHS
    takes", so ``D(x) ~ f`` alongside ``x ~ g`` is two equations binding one
    unknown: the document is unbalanced, and :func:`earthsci_ast.validate`
    reports exactly that, ``equation_count_mismatch`` at ``/models/<M>``. The
    build is the other place the same document arrives. Tie-breaking it — keeping
    the derivative and dropping the bare equation — integrates a system free of a
    constraint the file declares and reports the trajectory as the answer, so
    esm-libraries-spec §2.5.2 puts the conflict here, at construction, named.

    The check is over EQUATION SHAPES, not over the ``state``/``observed``
    split: the four derivative spellings :func:`_differentiated_lhs_target`
    recognizes all name the same differentiated unknown, and a bare-string LHS on
    that name is the competing definition whichever bucket flatten filed it in.
    """
    diff_targets: dict[str, Any] = {}
    bare_targets: dict[str, Any] = {}
    for eq in flat.equations:
        target = _differentiated_lhs_target(eq.lhs)
        if target is not None:
            diff_targets.setdefault(target, eq)
        elif isinstance(eq.lhs, str):
            bare_targets.setdefault(eq.lhs, eq)
    clash = sorted(set(diff_targets) & set(bare_targets))
    if not clash:
        _assert_no_redundant_definition(flat)
        return
    name = clash[0]
    diff_eq = diff_targets[name]
    bare_eq = bare_targets[name]
    raise _unbalanced(
        f"unknown {name!r} is defined twice — by "
        f"`{show_equation(diff_eq.lhs, diff_eq.rhs)}` and by "
        f"`{show_equation(bare_eq.lhs, bare_eq.rhs)}`. "
        f"esm-spec §4.9.4 counts an equation whichever form its LHS takes, so this "
        f"system has one more equation than it has unknowns to bind; keeping the "
        f"derivative and dropping the constraint would run a model the document does "
        f"not describe. Remove one of the two definitions."
    )


def _assert_no_redundant_definition(flat: FlattenedSystem) -> None:
    """Refuse a second WHOLE definition of an unknown that binds nothing new.

    The sibling above catches one shape of it — a derivative equation beside a
    bare-LHS one. This catches the rest: two bare-LHS definitions of one unknown,
    or two derivative equations on it. ``M.K ~ M.p`` beside ``M.K ~ 2·M.p`` is
    two equations for one unknown, which esm-spec §4.9.4 counts as unbalanced
    and :func:`earthsci_ast.validate` reports the same way.

    Only the case that binds NOTHING NEW is refused here. A second definition
    whose right-hand side names an unknown nothing else defines is a
    differential-algebraic constraint determining that unknown, not a redundant
    equation — a legitimate system, which the SymPy compiler solves and the NumPy
    interpreter refuses on its own grounds
    (``simulation_array._assert_no_unsolved_algebraic_constraint``). Refusing it
    here would take a document away from the compiler that can run it.
    """
    found = classify_second_whole_definition(flat)
    if found is None or found[0] != "unbalanced":
        return
    _kind, first, second, name, _undetermined = found
    raise _unbalanced(
        f"unknown {name!r} is defined twice — by "
        f"`{show_equation(first.lhs, first.rhs)}` and by "
        f"`{show_equation(second.lhs, second.rhs)}`. "
        f"esm-spec §4.9.4 counts an equation whichever form its LHS takes, and the "
        f"second binds no unknown the first did not, so this system has one more "
        f"equation than it has unknowns to bind. Remove one of the two definitions."
    )


def _refuse_ic_in_reaction_system(file: EsmFile) -> None:
    """esm-spec §11.4.1 ``ic_in_reaction_system``: an ``ic`` equation among a
    reaction system's ``constraint_equations`` is a structural error ``validate``
    reports, and no pathway applies it, so a build would run the species from its
    ``default`` with no diagnostic. Refused here, as Julia refuses it at load and
    Rust at its build."""
    for rs_name, rs in (file.reaction_systems or {}).items():
        for ce_idx, eq in enumerate(rs.constraint_equations or []):
            if getattr(getattr(eq, "lhs", None), "op", None) == "ic":
                raise SimulationError(
                    f"ic_in_reaction_system: /reaction_systems/{pointer_token(rs_name)}/constraint_equations/"
                    f"{ce_idx}: ic equation not allowed in a reaction system; a reaction "
                    f"system hosts no ic equations (a species' initial value is its "
                    f"`species.default`, or a scoped-reference ic equation in a model, "
                    f"esm-spec §11.4.1)"
                )


#: The structural-validation codes a build refuses on (esm-libraries-spec
#: §2.5.2). They are the reference-integrity findings: a name, reference or data
#: source the document uses and does not declare. Equation-count and unit
#: findings are not here: they stay ``validate``'s to report.
_BUILD_REFUSED_VALIDATION_CODES = frozenset(
    {
        "undefined_variable",
        "undefined_parameter",
        "undefined_species",
        "undefined_system",
        "undefined_index_set",
        "unresolved_scoped_ref",
        "event_var_undeclared",
        "data_source_undefined",
        "missing_required_field",
    }
)


def _refuse_reference_integrity_errors(file: EsmFile, base_path: str | None) -> None:
    """Refuse invalid references or direct join keys reported by ``validate``
    with the validator's code, pointer and message."""
    from .validation import validate

    for e in validate(file, base_path=base_path).structural_errors:
        # An inline test's references are the test runner's to report (esm-spec
        # §6.6); the build does not evaluate them.
        if "/tests/" in (e.path or ""):
            continue
        if e.code == JOIN_KEY_KIND:
            raise JoinKeyKindError(f"{e.code}: {e.path}: {e.message}")
        if e.code in _BUILD_REFUSED_VALIDATION_CODES:
            raise SimulationError(f"[{e.code}] {e.path}: {e.message} (esm-libraries-spec §2.5.2)")


class CallbackUnregisteredError(SimulationError):
    """An equation reads a ``callback`` coupling variable, and no callback is
    registered to supply it at construction (esm-spec §9.6.6)."""

    code = CALLBACK_UNREGISTERED


def _refuse_unregistered_callback_reads(file: EsmFile) -> None:
    """esm-spec §9.6.6 ``callback_unregistered``: an equation that reads a variable
    a ``callback`` coupling injects (``config.callback_variables[].name``) reads a
    value only a registered callback supplies. Nothing registers one at
    construction, so a build would read a placeholder the document does not
    describe."""
    injected: dict[str, str] = {}
    for entry in file.coupling or []:
        if getattr(entry, "coupling_type", None) != CouplingType.CALLBACK:
            continue
        for cv in (getattr(entry, "config", None) or {}).get("callback_variables") or []:
            name = cv.get("name") if isinstance(cv, dict) else None
            if isinstance(name, str):
                injected[name] = str(getattr(entry, "callback_id", None))
    if not injected:
        return

    def visit(model: Any, path: str) -> None:
        for eq in model.equations or []:
            for side in (eq.lhs, eq.rhs):
                for v in sorted(free_variables(side)):
                    if v in (model.variables or {}) or v not in injected:
                        continue
                    raise CallbackUnregisteredError(
                        f"{CALLBACK_UNREGISTERED}: '{path}' reads '{v}', which the `callback` "
                        f"coupling '{injected[v]}' supplies, but no callback is registered to "
                        f"supply it at construction; refusing the build rather than reading a "
                        f"value the document does not give (esm-spec §9.6.6)"
                    )
        for sub_name, sub in sorted((getattr(model, "subsystems", None) or {}).items()):
            if hasattr(sub, "equations"):
                visit(sub, f"{path}.{sub_name}")

    for name, model in sorted((file.models or {}).items()):
        visit(model, name)


def _refuse_unhonoured_float32(flat: FlattenedSystem) -> None:
    """Refuse every variable whose effective working precision is binary32 and
    that this binding does not evaluate in binary32 (CONFORMANCE_SPEC §5.18.2:
    "a binding that cannot honour a clause MUST refuse it").

    The effective precision is the variable's own ``element_type``, else the
    document's ``domain.element_type`` — and after esm-spec §4.7 "Working
    precision crosses a mount" a mounted binary32 leaf reaches here as exactly
    such per-variable declarations. The one construct this binding does carry in
    binary32 is the causal self-reference's carried cell (CONFORMANCE_SPEC
    §5.19.3a, ``numpy_interpreter.rounding_for_element_type``), so an observed
    defined by a recurrence is exempt; everything else would be evaluated in
    binary64 with nothing in the result to say so. A no-op for the Float64
    document.
    """
    from .recurrence import is_recurrence_candidate

    types = effective_element_types(flat)
    if not types:
        return
    swept: set[str] = set()
    for eq in flat.equations:
        lhs = eq.lhs
        if isinstance(lhs, str):
            var = flat.observed_variables.get(lhs) or flat.state_variables.get(lhs)
            shaped = bool(getattr(var, "shape", None)) if var is not None else False
            if is_recurrence_candidate(lhs, eq.rhs, array_shaped=shaped):
                swept.add(lhs)
    for name, element_type in types.items():
        if element_type == "Float32" and name not in swept:
            raise Float32UnsupportedError(
                f"variable '{name}' is declared binary32 (element_type \"Float32\"), but this "
                "compiler evaluates it in binary64; refusing the build rather than returning a "
                "binary64 answer (CONFORMANCE_SPEC §5.18.2). Build with compiler='jax', which "
                'implements binary32, or declare the variable "Float64"'
            )


def _refuse_reserved_lifting(flat: FlattenedSystem, evaluator: str) -> None:
    """esm-spec §10.5: refuse a ``variable_map`` whose ``lifting`` is ``mean`` or
    ``integral`` with ``unsupported_construct``. Flatten substitutes such an
    edge's source unreduced, so a build would read the raw array where the
    target expects its mean or integral: a wrong number with no diagnostic.
    Flatten records the edges (after ``coupling_import`` expansion) in
    ``flat.metadata.reserved_liftings``, so a build from a flattened system
    refuses them as a build from the document does."""
    for from_var, to_var, kind in flat.metadata.reserved_liftings:
        raise UnsupportedConstructError(
            "variable_map lifting",
            f"'{kind}' on the edge '{from_var}' -> '{to_var}' (reserved by "
            "esm-spec §10.5, not supported yet)",
            evaluator,
        )


def _refuse_unsupported_constructs(flat: FlattenedSystem, file: EsmFile | None) -> None:
    """esm-spec §9.6.6 ``unsupported_construct`` — refuse an event (continuous or
    discrete), an implicit equation or a Wiener-noise parameter before any
    pathway is built.

    Neither the SymPy scalar pathway nor the NumPy array interpreter runs an
    event, and neither solves an equation whose LHS is an expression. Both used
    to build anyway and report a number the document does not describe (issues
    #264 and #356). The SymPy pathway's continuous-event root functions only
    stop the integration at the first crossing; no affect is ever applied. The
    evaluator named in the message is the one the document's array-ness
    selects; an event is refused on every route, including the data-refresh
    ones.
    """
    evaluator = (
        "Python array interpreter"
        if _declares_resolvable_shape(flat)
        or any(_has_array_op(eq.lhs) or _has_array_op(eq.rhs) for eq in flat.equations)
        else "Python scalar interpreter"
    )
    _refuse_reserved_lifting(flat, evaluator)
    # `flatten` lifts only the TOP-LEVEL components' events, so an event owned by
    # an inline subsystem is not in `flat` at all; look for it in the document.
    found = next(
        (
            (construct, events[0])
            for construct, events in (
                ("continuous event", flat.continuous_events),
                ("discrete event", flat.discrete_events),
            )
            if events
        ),
        None,
    )
    if found is None and file is not None:
        found = _first_subsystem_event(file)
    if found is None and file is not None:
        # A coupling-level event is lowered by no pathway: refused unless the
        # caller stripped its class (``esm_problem(..., strip=...)``). The
        # coupling read is the one after ``coupling_import`` expansion, which is
        # what ``flatten`` applies: an event edge a library brings in counts.
        from .coupling_imports import expand_coupling_imports

        taken = _strip.STRIP_TAKEN.get()
        for entry in expand_coupling_imports(file):
            if getattr(entry, "coupling_type", None) != CouplingType.EVENT:
                continue
            kind = "continuous" if entry.event_type == "continuous" else "discrete"
            if f"{kind}_events" not in taken:
                found = (f"{kind} event", entry)
                break
    if found is not None:
        construct, event = found
        name = getattr(event, "name", None)
        raise UnsupportedConstructError(construct, f"'{name}'" if name else "(unnamed)", evaluator)
    for eq in flat.equations:
        if is_implicit_lhs(eq.lhs):
            raise UnsupportedConstructError(
                "implicit equation",
                f"`{show_equation(eq.lhs, eq.rhs)}`",
                evaluator,
            )
    # A Wiener-noise parameter (``update.kind = "wiener"``) makes the document an
    # SDE. Neither pathway integrates one: both read the noise as a constant and
    # report the trajectory of a different, deterministic model.
    if flat.brownian_parameters:
        name = next(iter(flat.brownian_parameters))
        raise UnsupportedConstructError("Wiener noise", f"parameter '{name}'", evaluator)
    # A parameter that recomputes ITSELF from a symbolic ``expression`` update
    # (esm-spec §5.4) is the 1.0.0 spelling of an event that writes it:
    # ``crossing`` replaces a continuous event, ``schedule`` / ``condition`` a
    # discrete one. Neither pathway fires events, so building it anyway freezes
    # the parameter at its default. An update read ``from`` a data source or
    # supplied by a registered ``handler`` is filled from outside the model.
    for name in sorted(flat.discrete_parameters):
        update = flat.discrete_parameters[name].update
        rules = update if isinstance(update, list) else [update] if update else []
        for rule in rules:
            if rule.kind != "wiener" and rule.expression is not None:
                construct = "continuous event" if rule.kind == "crossing" else "discrete event"
                raise UnsupportedConstructError(
                    construct,
                    f"(the `{rule.kind}` update of parameter '{name}', which recomputes "
                    f"it from an expression)",
                    evaluator,
                )


def _first_subsystem_event(file: EsmFile) -> tuple[str, Any] | None:
    """The first event an inline subsystem declares, at any depth under any model
    or reaction system of ``file``, a continuous one before a discrete one, as
    ``(construct, event)``; ``None`` when there is none."""

    def in_subsystems(component: Any) -> tuple[str, Any] | None:
        for sub in (getattr(component, "subsystems", None) or {}).values():
            for construct, attr in (
                ("continuous event", "continuous_events"),
                ("discrete event", "discrete_events"),
            ):
                events = getattr(sub, attr, None)
                if events:
                    return construct, events[0]
            found = in_subsystems(sub)
            if found is not None:
                return found
        return None

    for component in [*file.models.values(), *file.reaction_systems.values()]:
        found = in_subsystems(component)
        if found is not None:
            return found
    return None


def _assert_no_unlowered_operator(flat: FlattenedSystem) -> None:
    """esm-spec §9.6.3 constraint 6 / §9.6.8 — the pre-evaluation rewrite-target gate.

    The spec makes this a WALK, not a reachability test: "before a component is
    EVALUATED or COMPILED for simulation, its expression trees are walked; any
    node whose ``op`` is not in the evaluable-core set (§4.2) — including a
    spatial ``D``, or any ``D`` in a right-hand-side / evaluation position — is
    rejected with diagnostic ``unlowered_operator``". §9.6.8 calls it "the sole
    guarantee that a rewrite-target op cannot reach evaluation", and §9.6.3
    constraint 6 is what a constrained rule that never fires falls through to.

    Python used to have no such walk. Both pathways raised ``unlowered_operator``
    REACTIVELY, when the evaluator happened to reach the node — which made the
    gate an artifact of the engine rather than of the document. The scalar-SymPy
    pathway lambdifies every observed eagerly and so tripped over a surviving
    op in a DEAD observed; the NumPy pathway evaluates observeds lazily and
    never reached one. The same document therefore passed or failed on which
    engine the router picked. Walking here, at the one front door every build
    routes through, makes the answer a property of the document — and it stays
    one now that the engine is the caller's to name, since a gate that fires
    before any compiler is consulted cannot depend on which one was.

    Scope. Equations (which is where flatten puts every observed body) and the
    ``ic`` right-hand sides — the trees that are compiled for simulation. A
    ``D`` is evaluable-core ONLY in its structural equation-LHS role, where it
    names the differentiated state and is never evaluated; ``args`` of an LHS
    ``faq`` are still LHS, so the array-level spelling
    ``aggregate{k}(D(theta[k]))`` stays legal. Anywhere on a right-hand side,
    any ``D`` at all is a rewrite target — exactly the rule
    :mod:`earthsci_ast.numpy_interpreter` already applies at evaluation.

    This does NOT narrow CONFORMANCE_SPEC §5.27.3 ("a dead observed is still an
    observed"): §5.27.3 is about a dead observed's field staying READABLE
    however the build chose to treat it, and a dead observed whose body is fully
    lowered is untouched here. What the walk refuses is a rewrite-target op that
    no rule eliminated — dead or live, which is §9.6.3's point.

    The same walk refuses an evaluable-core op no pathway evaluates
    (``unevaluable_operator``, esm-spec §9.6.6) — before any pathway is chosen,
    so an op in an untaken ``ifelse`` branch is refused rather than skipped.

    Runs AFTER the §4.7.6.12 surviving-spatial-dimension check above, so a
    document that trips both keeps the diagnostic it has always reported. Both
    carry ``code = "unlowered_operator"``.
    """
    registry = getattr(flat, "template_registry", None)
    passed: set[tuple[int, bool, bool]] = set()
    for eq in flat.equations:
        _walk_for_unlowered(
            eq.lhs,
            structural_derivative_ok=True,
            registry=registry,
            index_sets=flat.index_sets,
            passed=passed,
        )
        _walk_for_unlowered(
            eq.rhs,
            structural_derivative_ok=False,
            registry=registry,
            index_sets=flat.index_sets,
            passed=passed,
        )
        _refuse_array_valued_bool_and_or(eq.rhs)
    for _target, rhs in flat.field_ics:
        _walk_for_unlowered(
            rhs,
            structural_derivative_ok=False,
            registry=registry,
            index_sets=flat.index_sets,
            passed=passed,
        )


def _refuse_array_valued_bool_and_or(expr: Any) -> None:
    """CONFORMANCE_SPEC §5.6.1: the numeric evaluators reject an ARRAY-valued
    ``bool_and_or`` reduction — a ``faq`` with an output index that contracts
    another — at build, under every compiler. A scalar one runs. A
    value-invention node (``distinct``, a ``key``) or an addressable producer
    (``id``) yields an index set, not an array, and is not this."""
    for node in walk_once(expr):
        if (
            isinstance(node, ExprNode)
            and node.op == "faq"
            and node.semiring == "bool_and_or"
            and not node.distinct
            and node.key is None
            and node.id is None
        ):
            out = [o for o in (node.output_idx or []) if isinstance(o, str)]
            if out and any(k not in out for k in (node.ranges or {})):
                raise SimulationError(
                    "array-valued `bool_and_or` reduction: the numeric evaluators reject a "
                    "`bool_and_or` faq that has output indices and contracts one "
                    "(CONFORMANCE_SPEC §5.6.1); a scalar one, with no output index, runs"
                )


#: Evaluable-core ops no Python pathway evaluates, refused at the front door with
#: ``unevaluable_operator`` (esm-spec §9.6.6) when they stand OUTSIDE a ``faq``.
#: Inside one they may be a value-invention producer (``value_invention``'s
#: ``_VI_BODY_OPS``), which the build materializes before anything is evaluated,
#: so the walk leaves those to that stage.
_FRONT_DOOR_UNEVALUABLE_OPS: frozenset[str] = frozenset({"distinct", "enum", "apply_operator"})


def _walk_for_unlowered(
    expr: Any,
    *,
    structural_derivative_ok: bool,
    inside_faq: bool = False,
    registry: Any = None,
    index_sets: dict[str, Any] | None = None,
    passed: set[tuple[int, bool, bool]] | None = None,
) -> None:
    """Raise on the first non-evaluable-core node in ``expr`` (pre-order).

    ``structural_derivative_ok`` marks an equation-LHS tree, the one position
    where a time ``D`` is core (§4.2). It propagates to children so a ``D``
    nested under an LHS ``faq`` is still structural. ``registry`` (the
    flattened system's merged definition registry) names, for an unresolved
    call of a defined operator, each definition of it in scope and why it was
    not eligible (esm-spec §9.6.6). ``passed`` holds each node already accepted,
    with the position it was accepted in, and is shared by the calls of one gate.
    """
    if not isinstance(expr, ExprNode):
        return
    if passed is None:
        passed = set()
    position = (id(expr), structural_derivative_ok, inside_faq)
    if position in passed:
        return
    passed.add(position)
    op = expr.op
    if op == "D":
        if not structural_derivative_ok or op_registry.is_rewrite_target_derivative(
            op, getattr(expr, "wrt", None)
        ):
            raise UnreachableSpatialOperatorError(op)
    elif op not in _EVALUABLE_CORE_OPS:
        from .lower_expression_templates import explain_unresolved_call
        from .serialize import _serialize_expression

        raise UnreachableSpatialOperatorError(
            op, explain_unresolved_call(_serialize_expression(expr), registry)
        )
    elif op in _FRONT_DOOR_UNEVALUABLE_OPS and not inside_faq and not structural_derivative_ok:
        raise UnevaluableOperatorError(op)
    if expr.join and index_sets:
        # A caller-supplied flattened system can bypass document validation.
        from .structural_checks import _check_join_key_kinds

        def refuse(code, _pointer, message, _details):
            raise JoinKeyKindError(f"{code}: {message}")

        _check_join_key_kinds(expr.ranges or {}, expr.join, index_sets, "", refuse)
    for child in iter_children(expr):
        _walk_for_unlowered(
            child,
            structural_derivative_ok=structural_derivative_ok,
            inside_faq=inside_faq or op == "faq",
            registry=registry,
            index_sets=index_sets,
            passed=passed,
        )


def policy_for(prob: EsmProblem) -> CompilerPolicy:
    """The compiler policy this problem was BUILT with, for re-installing.

    Construction exercises every evaluation it can reach, but two kinds of
    evaluation happen later and must stay under the same compiler: a
    cadence-segmented engine builds its right-hand side per SEGMENT during
    ``solve``, and :func:`remake` rebuilds on a substituted parameter. Without
    the policy re-installed those would walk per cell in silence under
    ``native`` — a fallback, which esm-libraries-spec §2.5.10 forbids outright —
    and under ``interpreter`` they would quietly run the fast tiers instead of
    the reference.

    The report is the SAME object, so a segment build's landings append to the
    record the caller reads off the problem rather than starting a new one.
    """
    return CompilerPolicy(
        compiler=prob.compiler,
        strict=prob.compiler == "native",
        every_tier_off=prob.compiler == "interpreter",
        report=prob.compiler_report,
        runtime_array_parameters=prob.runtime_array_parameters,
    )


# --------------------------------------------------------------------------- #
# solve (esm-libraries-spec §2.5.3)
# --------------------------------------------------------------------------- #


def solve(
    prob: EsmProblem | EnsembleProblem,
    *,
    alg: str | None = None,
    abstol: float | None = None,
    reltol: float | None = None,
    saveat: Any = None,
    callback: Any = None,
    maxiters: int | None = None,
    trajectories: int | None = None,
    backend: SolveBackend | str | None = None,
) -> Solution | list[Solution]:
    """Run ``prob`` to completion and return its :class:`Solution`.

    A Problem ``strip`` removed constructs from is refused with
    ``stripped_problem_not_solvable`` (API_SPEC §5.8).

    The vocabulary is SciML's, not SciPy's (API_SPEC §4): ``alg`` (not
    ``method``), ``abstol`` (not ``atol``), ``reltol`` (not ``rtol``), ``saveat``
    (not ``t_eval``). The defaults — ``reltol=1e-4``, ``abstol=1e-6`` — are the
    canonical cross-binding ones, so Julia, Python and Rust solving the same
    document with default options produce comparable trajectories. Pass an
    explicit tolerance when accuracy matters.

    Parameters
    ----------
    prob:
        The :class:`EsmProblem` to run, or an :class:`EnsembleProblem` (in which
        case ``trajectories`` is required and a ``list`` of solutions comes
        back).
    alg:
        The solver algorithm. This binding's ecosystem has no first-class
        algorithm object, so a SciPy method name is accepted (§2.5.3). ``None``
        is :data:`DEFAULT_ALG`, or a ``backend``'s own default.
    abstol, reltol:
        Absolute and relative INTEGRATION tolerances. ``None`` (the default)
        means "not given" and resolves per esm-spec §2.2.2, most-specific
        first: an explicit argument here, then the document's
        ``solver.abstol`` / ``solver.reltol`` (§2.2), then the binding default
        (``abstol`` 1e-6, ``reltol`` 1e-4). The two resolve independently, so a
        document declaring only ``reltol`` leaves ``abstol`` on the default.

        These are a different quantity from the ``tolerance`` object an
        assertion is COMPARED at (§6.6.4), which resolves on its own chain.
    saveat:
        Output times: an explicit sequence, or a scalar output STEP measured
        from ``tspan[0]``. ``None`` keeps the dense uniform default grid.
    callback:
        REPLACES the EsmProblem's callback set entirely — it does not append or
        merge (§2.5.4). To extend it, compose explicitly with
        ``callbacks(prob) + extra``.
    maxiters:
        Budget of right-hand-side evaluations. When spent, the run stops and
        reports :attr:`ReturnCode.MaxIters`. ``None`` (the default) is
        unbudgeted.
    backend:
        The integrator that runs the Problem in place of SciPy: a function of the
        form :class:`~earthsci_ast.solver_backend.SolveBackend`, or the name of an
        installed package that provides one, such as ``"earthsci_integrator"``.
        Only a Problem built with ``compiler="jax"`` can be handed over; any other,
        or a package that is not installed, is ``compiler_unavailable``. Callbacks
        run only with SciPy, so naming both is an error. Segmented runs with
        loaders or discrete providers also require SciPy.

    Returns
    -------
    Solution
        Indexed by variable NAME, carrying a
        :class:`~earthsci_ast.simulation_common.ReturnCode`. A failure that the
        solver or the model reports comes back as a non-``Success`` code, not an
        exception, so interactive workflows can branch on it; a dimensionality
        violation still raises.
    """
    if isinstance(prob, EsmProblem):
        _strip.refuse_stripped(prob, "solve")
    if isinstance(prob, EnsembleProblem):
        # `abstol` / `reltol` are forwarded UNRESOLVED — still `None` when the
        # caller named nothing. Resolving here would turn "caller said nothing"
        # into an explicit binding default at level 1 of the §2.2.2 chain, and
        # each trajectory's own document could then never win. The recursive
        # `solve()` on each member problem runs the chain against that member's
        # document.
        return prob.solve(
            trajectories=trajectories,
            alg=alg,
            abstol=abstol,
            reltol=reltol,
            saveat=saveat,
            callback=callback,
            maxiters=maxiters,
            backend=backend,
        )

    # esm-spec §2.2.2: caller > document `solver` block > binding default. Read
    # from the typed block the EsmProblem captured at construction, so the order
    # holds however the problem was built (`prob.doc` is populated only on the
    # pushdown-rewrite path).
    abstol, reltol = _integration_tolerances(prob, abstol, reltol)
    if backend is None and not SCIPY_AVAILABLE:
        return _failure_result(_scipy_missing_message("solve"))

    # §2.5.4: an explicit `callback` REPLACES the EsmProblem's set. `None` means
    # "not given", which is what leaves the EsmProblem's own set in force.
    cbs = prob.callbacks if callback is None else CallbackSet(callback)
    cb = cbs if cbs else None

    with use_policy(policy_for(prob)), phase_scope("solve"):
        if backend is not None:
            run = resolve_backend(backend, prob.compiler)
            if prob.engine in ("loaders", "discrete_providers"):
                raise ValueError("solve: segmented problems cannot run with a backend")
            if cb is not None:
                raise ValueError(
                    "solve: callbacks do not run with a backend; give one or the other"
                )
            times = _saveat_times(saveat, *prob.tspan)
            sol = run(
                prob,
                alg=alg,
                abstol=abstol,
                reltol=reltol,
                saveat=None if times is None else times.tolist(),
                maxiters=maxiters,
            )
            return _with_merged_renames(prob, sol)
        sol = _solve_engine(
            prob, DEFAULT_ALG if alg is None else alg, reltol, abstol, saveat, cb, maxiters
        )
        if sol.nfev:
            sol.precision = _integrator_precision(prob)
        return sol


def _integration_tolerances(
    prob: EsmProblem, abstol: float | None, reltol: float | None
) -> tuple[float, float]:
    """The tolerances ``prob`` is integrated to (esm-spec §2.2.2). Refuses a relative
    one that its binary32 states cannot reach (§11.3.2)."""
    source = reltol_source(prob.solver, reltol)
    abstol, reltol = resolve_tolerances(prob.solver, abstol=abstol, reltol=reltol)
    if prob.tspan[1] > prob.tspan[0]:
        refuse_tolerance(reltol, source, _narrow_states(prob)[0])
    return abstol, reltol


def _narrow_states(prob: EsmProblem) -> tuple[list[str], int]:
    """The integrated states stored in binary32, and the number of all of them. A
    state over an empty index set stores nothing and is neither."""
    build = prob.build
    if build is None and prob.segment_seed is not None:
        build = prob.segment_seed.build
    if build is None:
        return [], 0
    narrow, slots = build.narrow_states, build.state_layout
    if narrow is None:
        return [], len(build.state_names)
    stored = [n for n in build.state_names if narrow[slots[n]].size]
    return [n for n in stored if narrow[slots[n]].all()], len(stored)


def _integrator_precision(prob: EsmProblem) -> IntegratorPrecision:
    narrow, count = _narrow_states(prob)
    state = "Float64" if not narrow else "Float32" if len(narrow) == count else "mixed"
    return IntegratorPrecision(state=state)


def _solve_engine(
    prob: EsmProblem,
    alg: str,
    reltol: float,
    abstol: float,
    saveat: Any,
    cb: Any,
    maxiters: int | None,
) -> Solution:
    """Dispatch a resolved run onto its segmenting engine, under the problem's
    own compiler policy (installed by :func:`solve`)."""
    output_times = (
        _saveat_times(saveat, *prob.tspan)
        if prob.engine in ("discrete_providers", "loaders")
        else None
    )
    if prob.engine == "discrete_providers":
        sol = _simulate_with_discrete_providers(
            prob.flat,
            prob.tspan,
            prob.p,
            prob.u0,
            alg,
            reltol,
            abstol,
            prob.providers or {},
            prob.inspect,
            maxiters=maxiters,
            static_cache=prob.static_cache,
            seed=prob.segment_seed,
            const_array_boundaries=prob.const_array_boundaries,
            output_times=output_times,
        )
        return _with_merged_renames(prob, _finish_segmented(sol, output_times, cb))
    if prob.engine == "loaders":
        sol = _simulate_with_loaders(
            prob.flat,
            prob.tspan,
            prob.p,
            prob.u0,
            alg,
            rtol=reltol,
            atol=abstol,
            loader_provider=prob.loader_provider,
            provider_factory=prob.provider_factory,
            maxiters=maxiters,
            static_cache=prob.static_cache,
            seed=prob.segment_seed,
            const_array_boundaries=prob.const_array_boundaries,
            output_times=output_times,
        )
        return _with_merged_renames(prob, _finish_segmented(sol, output_times, cb))
    if prob.engine == "array":
        return _with_merged_renames(
            prob,
            _simulate_with_numpy(
                prob.flat,
                prob.tspan,
                prob.p,
                prob.u0,
                alg,
                rtol=reltol,
                atol=abstol,
                loader_arrays=prob.const_arrays,
                prebuilt=prob.build,
                const_array_boundaries=prob.const_array_boundaries,
                maxiters=maxiters,
                saveat=saveat,
                callback=cb,
            ),
        )
    return _with_merged_renames(
        prob,
        _simulate_scalar(
            prob.flat,
            prob.tspan,
            prob.p,
            prob.u0,
            alg,
            reltol,
            abstol,
            prob.cse,
            prebuilt=prob.scalar_build,
            maxiters=maxiters,
            saveat=saveat,
            callback=cb,
        ),
    )


def _with_merged_renames(prob: EsmProblem, sol: Solution) -> Solution:
    """Stamp the flatten-time merge map onto a finished solution (issue #230).

    A caller reading ``sol["Sink.O3"]`` after an ``operator_compose`` renaming
    match folded it into ``Chem.O3`` is naming a state that MOVED. The solution
    is the one object such a caller holds and the flattened system is not in its
    hand, so the map travels with the result; :meth:`Solution.resolve_name`
    consults it only for a name the solution does not already carry.

    Mutates in place rather than rebuilding: the pathways return solutions built
    at four different sites, and a rebuild would have to keep every optional
    field of each in step.
    """
    renames = prob.flat.metadata.merged_variable_renames
    if renames:
        sol.merged_renames = dict(renames)
    return sol


def _finish_segmented(sol: Solution, want: np.ndarray | None, cb: Any) -> Solution:
    """Select saved nodes from the stitched trajectory and run the callback."""
    if want is not None and sol.t.size:
        # A failed segment leaves its accepted prefix. Interpolation
        # is only defined over that prefix.
        if sol.retcode is not ReturnCode.Success:
            want = want[(want >= sol.t[0]) & (want <= sol.t[-1])]
        y = np.empty((sol.y.shape[0], want.size), dtype=float)
        for i, row in enumerate(sol.y):
            y[i] = np.interp(want, sol.t, row)
        sol = Solution(
            t=want,
            y=y,
            vars=list(sol.vars),
            retcode=sol.retcode,
            message=sol.message,
            nfev=sol.nfev,
            njev=sol.njev,
            nlu=sol.nlu,
            events=sol.events,
        )
    if cb is not None:
        cb(sol.t, sol.y)
    return sol


def callbacks(prob: EsmProblem) -> CallbackSet:
    """The EsmProblem's callback set (esm-libraries-spec §2.5.4).

    Stable API in every simulation-capable binding for one reason: a ``callback``
    argument to :func:`solve` REPLACES this set, so without a way to read it back
    a EsmProblem-level callback would be impossible to extend. Compose explicitly::

        solve(prob, callback=callbacks(prob) + my_extra_callback)
    """
    return prob.callbacks


# --------------------------------------------------------------------------- #
# remake (esm-libraries-spec §2.5.5)
# --------------------------------------------------------------------------- #


def remake(
    prob: EsmProblem,
    *,
    p: dict[str, float] | None = None,
    u0: dict[str, float] | None = None,
    tspan: tuple[float, float] | None = None,
) -> EsmProblem:
    """A NEW EsmProblem with the named substitutions applied, everything else shared.

    It never mutates ``prob``, and it never redoes the parts of construction the
    substitution cannot have invalidated: the flattened system is shared (so the
    SymPy lambdify cache carries over), the materialized provider arrays are
    shared (a changed parameter never re-fetches a provider), and the
    loader-invariant build products — the value-invention join buffers and the
    conservative-regrid geometry — are shared through the parent's static cache.

    ``tspan``-only substitution rebinds nothing at all: the compiled right-hand
    side does not depend on the interval, so the new EsmProblem reuses it verbatim.

    A substitution the EsmProblem cannot honour without a rebuild RAISES, naming
    the parameter and the class that makes it un-substitutable, rather than
    silently rebuilding or silently ignoring it. Under ``compiler="jax"`` that
    includes a parameter whose value shaped the compiled program (one that a join
    key or a range reads, or an array that ``runtime_array_parameters`` does not
    name); any other parameter is an argument of the program, and substituting it
    compiles nothing.
    """
    # Resolve merged-away spellings before anything reads the keys, exactly as
    # `esm_problem` does at the build front door (issue #230): `prob.p` /
    # `prob.u0` are already resolved, so only the caller's new keys need it.
    renames = dict(prob.flat.metadata.merged_variable_renames)
    p = None if p is None else resolve_merged_renames(renames, p)
    u0 = None if u0 is None else resolve_merged_renames(renames, u0)

    new_p = dict(prob.p) if p is None else {**prob.p, **p}
    new_u0 = dict(prob.u0) if u0 is None else {**prob.u0, **u0}
    new_tspan = prob.tspan if tspan is None else (float(tspan[0]), float(tspan[1]))

    if p:
        # The metaparameter check comes FIRST: a metaparameter is not a
        # parameter, so the generic override-key check would report it as merely
        # unknown, which is true but useless — it hides the reason.
        #
        # A metaparameter is closed at LOAD (esm-spec §9.7.6): it sizes index
        # sets, so substituting one changes the SHAPE of the system, not a value
        # in it. There is nothing to substitute into — build a new EsmProblem.
        clash = sorted(set(p) & set(prob.metaparameters))
        if clash:
            raise SimulationError(
                f"remake: '{clash[0]}' is a METAPARAMETER of this document, not a "
                f"substitutable parameter — it is closed at load and sizes the "
                f"system's index sets, so changing it changes the shape of the "
                f"state vector. Build a new EsmProblem with "
                f"esm_problem(..., metaparameters={{'{clash[0]}': ...}})."
            )
        check_parameter_override_keys(prob.flat.parameters, p, flat_namespace_scope(prob.flat))
        # A gated provider's fetch was SLICED to the support set value-invention
        # derived from the parameters at construction. Substituting a parameter
        # can move that set, and re-fetching is exactly what remake must not do.
        if prob.gated_provider_keys:
            raise SimulationError(
                f"remake: this EsmProblem carries GATED providers "
                f"({', '.join(prob.gated_provider_keys)}), whose fetch was pre-sliced "
                f"to the support set derived from the build-time parameters; "
                f"substituting '{sorted(p)[0]}' could move that set, and remake must "
                f"not re-fetch provider data. Build a new EsmProblem with esm_problem()."
            )

    # A new start re-evaluates every `ic` right-hand side there (esm-spec
    # §11.4.2), so it rebuilds the initial state as a new `p` or `u0` does.
    new_start = new_tspan[0] != prob.tspan[0]
    rebind = p is not None or u0 is not None or new_start
    build = prob.build
    scalar_build = prob.scalar_build
    # The seed was built for the ORIGINAL p / u0 / tspan, so a remake that
    # rebinds any of them must not start from it. Dropping it costs the new
    # problem one segment-0 build at its first run, which is what an
    # unseeded segmented problem has always paid.
    segment_seed = None if rebind or tspan is not None else prob.segment_seed
    # The rebuild is the SAME compiler's: a remake that quietly changed strategy
    # would make `prob.compiler` describe the original build only.
    # A stripped Problem's rebuild strips what its construction stripped: the
    # implicit initialization system stays the caller's (API_SPEC §5.8).
    with use_policy(policy_for(prob)), phase_scope("construction"), _strip_taken(prob):
        if rebind and prob.engine == "array":
            ic_sampler = _ic_start_samples(
                prob.flat,
                prob.providers,
                prob.const_arrays,
                {
                    *prob.gated_provider_keys,
                    *(
                        str(k)
                        for k, v in (prob.providers or {}).items()
                        if _provider_is_discrete(v)
                    ),
                },
                new_tspan[0],
                prob.sample_time,
            )
            if prob.compiler == "jax":
                build = prob.build.rebound(
                    new_p, new_u0, start_time=new_tspan[0], ic_start_samples=ic_sampler
                )
            else:
                build = single_build(prob.compiler)(
                    prob.flat,
                    new_p,
                    new_u0,
                    loader_arrays=prob.const_arrays,
                    static_cache=prob.static_cache,
                    sample_time=prob.sample_time,
                    build_only=True,
                    start_time=new_tspan[0],
                    const_array_boundaries=prob.const_array_boundaries,
                    ic_start_samples=ic_sampler,
                )
                exercise_every_evaluation(prob.flat, build, prob.sample_time)
        elif rebind and prob.engine == "scalar":
            scalar_build = _build_scalar_rhs(
                prob.flat, new_p, new_u0, cse=prob.cse, t0=new_tspan[0]
            )
        elif rebind and prob.compiler == "jax" and prob.segment_seed is not None:
            # A new span has other boundaries, so its first segment is set up again,
            # but a parameter that shaped the program is refused all the same.
            seeded = prob.segment_seed.build.rebound(new_p, new_u0)
            if tspan is None:
                segment_seed = replace(prob.segment_seed, build=seeded)

    return EsmProblem(
        flat=prob.flat,
        tspan=new_tspan,
        p=new_p,
        u0=new_u0,
        compiler=prob.compiler,
        compiler_report=prob.compiler_report,
        engine=prob.engine,
        segment_seed=segment_seed,
        build=build,
        scalar_build=scalar_build,
        scalar_build_error=None if scalar_build is not None else prob.scalar_build_error,
        const_arrays=prob.const_arrays,
        const_array_boundaries=prob.const_array_boundaries,
        providers=prob.providers,
        gated_provider_keys=list(prob.gated_provider_keys),
        doc=prob.doc,
        solver=prob.solver,
        model_name=prob.model_name,
        metaparameters=dict(prob.metaparameters),
        sample_time=prob.sample_time,
        cse=prob.cse,
        loader_provider=prob.loader_provider,
        provider_factory=prob.provider_factory,
        inspect=prob.inspect,
        callbacks=prob.callbacks,
        static_cache=prob.static_cache,
        # What `strip` removed is a property of the build, not of the values
        # substituted here: a remade stripped Problem is still refused by
        # `solve` and `init`.
        stripped=prob.stripped,
        runtime_array_parameters=prob.runtime_array_parameters,
    )


# --------------------------------------------------------------------------- #
# Stepping (esm-libraries-spec §2.5.6)
# --------------------------------------------------------------------------- #


#: SciPy's steppable solver classes, keyed by the ``alg`` name :func:`solve`
#: takes. Imported lazily by :func:`init` so constructing a EsmProblem never needs
#: SciPy (§2.5.9).
_STEPPABLE_ALGS = ("RK45", "RK23", "DOP853", "Radau", "BDF", "LSODA")


@contextlib.contextmanager
def _strip_taken(prob: EsmProblem):
    """The strip classes ``prob`` was built with, in scope for a rebuild."""
    token = _strip.STRIP_TAKEN.set(tuple(prob.stripped.strip) if prob.stripped is not None else ())
    try:
        yield
    finally:
        _strip.STRIP_TAKEN.reset(token)


def _stepped_under_policy(rhs: Callable, policy: CompilerPolicy) -> Callable:
    """Wrap a right-hand side so each evaluation runs under ``policy``.

    Without this an ``interpreter`` integrator would quietly step on the fast
    tiers — the one thing the reference must not do — and a ``native`` one would
    walk per cell in silence if a step reached a node construction did not.
    """

    def stepped(t: float, y: np.ndarray) -> np.ndarray:
        with use_policy(policy), phase_scope("rhs"):
            return rhs(t, y)

    return stepped


class Integrator:
    """A stepping integrator over a :class:`EsmProblem` (esm-libraries-spec §2.5.6).

    Build one with :func:`init`, advance it with :func:`step` (or
    :meth:`Integrator.step`), and run it out with :func:`solve_all`. This is the
    same lifecycle :func:`solve` performs internally, exposed for callers that
    need to interleave their own work with the integration — a coupling driver
    in a host model, an interactive session, a progress UI.

    Python has no ``!`` convention, so the spec's ``step!`` / ``solve!`` are
    spelled :func:`step` / :func:`solve_all`; both mutate the integrator, as
    their Julia twins do. An Integrator is also iterable, yielding ``(t, u)``
    after each accepted step::

        for t, u in init(prob):
            ...

    ``u`` is the current state vector; :meth:`__getitem__` indexes it BY NAME
    (§2.5.7), as a :class:`Solution` does.

    ``abstol`` / ``reltol`` resolve on the esm-spec §2.2.2 chain — call site,
    then the document's ``solver`` block, then the binding default — the same
    chain :func:`solve` runs, because it belongs to a document being integrated
    rather than to one entry point. The resolved values are readable back as
    :attr:`abstol` / :attr:`reltol`.
    """

    def __init__(
        self,
        prob: EsmProblem,
        *,
        alg: str = DEFAULT_ALG,
        abstol: float | None = None,
        reltol: float | None = None,
        callback: Any = None,
        maxiters: int | None = None,
    ) -> None:
        if not SCIPY_AVAILABLE:
            raise SimulationError(_scipy_missing_message("step"))
        if prob.engine in ("loaders", "discrete_providers"):
            raise SimulationError(
                f"init: the {prob.engine!r} pathway rebuilds its right-hand side at "
                f"every cadence boundary, so it has no single steppable integrator. "
                f"Run it with solve()."
            )
        import scipy.integrate as _si

        if alg not in _STEPPABLE_ALGS:
            raise SimulationError(
                f"init: alg={alg!r} is not a steppable SciPy solver "
                f"(have: {', '.join(_STEPPABLE_ALGS)})"
            )
        # esm-spec §2.2.2: caller > the document's `solver` block > binding
        # default, per field. The chain belongs to "a document is being
        # integrated", not to the `solve()` call site, so it runs at THIS door
        # too — otherwise ``solve(prob)`` honoured a declared ``abstol`` and
        # ``init(prob)`` + ``step`` silently did not, on the same document.
        #
        # ``None`` (not ``DEFAULT_ABSTOL``) is what makes level 1 expressible: a
        # concrete default here would be indistinguishable from a caller who
        # passed that value, and the document could never win. The chain tests
        # ``is not None`` rather than truthiness, so a declared ``0.0`` — a
        # value the author SET — is not swallowed.
        abstol, reltol = _integration_tolerances(prob, abstol, reltol)
        rhs, y0, names = _rhs_of(prob)
        # Every step runs under the problem's own compiler. `solve` installs the
        # policy once around the whole run; a stepping integrator has no such
        # scope — the caller drives it — so the right-hand side carries it. Two
        # ContextVar sets per evaluation, against a whole right-hand side.
        rhs = _stepped_under_policy(rhs, policy_for(prob))
        self.prob = prob
        self.vars: list[str] = names
        #: The effective INTEGRATION tolerances this integrator holds, after the
        #: §2.2.2 chain. A different quantity from the assertion-comparison
        #: ``tolerance`` object of §6.6.4.
        self.abstol: float = abstol
        self.reltol: float = reltol
        self.callbacks: CallbackSet = prob.callbacks if callback is None else CallbackSet(callback)
        self.retcode: ReturnCode | None = None
        self.message: str = ""
        narrow = None if prob.build is None else prob.build.narrow_states
        self._solver = storing_states(getattr(_si, alg), narrow)(
            _limit_iters(rhs, maxiters),
            float(prob.tspan[0]),
            np.asarray(y0, dtype=float),
            float(prob.tspan[1]),
            rtol=reltol,
            atol=abstol,
        )
        self._ts: list[float] = [float(prob.tspan[0])]
        self._us: list[np.ndarray] = [np.array(y0, dtype=float)]

    # ---- state -----------------------------------------------------------
    @property
    def t(self) -> float:
        """The current time."""
        return float(self._solver.t)

    @property
    def u(self) -> np.ndarray:
        """The current state vector."""
        return np.asarray(self._solver.y)

    def __getitem__(self, key: str | int) -> Any:
        """``integrator[name]`` — the named variable's current value."""
        if isinstance(key, (int, np.integer)):
            return float(self.u[int(key)])
        name = str(key)
        if name in self.vars:
            return float(self.u[self.vars.index(name)])
        tails = [i for i, v in enumerate(self.vars) if v.rsplit(".", 1)[-1] == name]
        if len(tails) == 1:
            return float(self.u[tails[0]])
        rows = [i for i, v in enumerate(self.vars) if v.split("[", 1)[0] in (name,)]
        if rows:
            return np.asarray(self.u[rows])
        raise KeyError(f"{name!r} is not a state of this integrator")

    # ---- stepping --------------------------------------------------------
    def step(self) -> ReturnCode | None:
        """Advance one accepted solver step.

        Returns ``None`` while the integration is still running, and the final
        :class:`~earthsci_ast.simulation_common.ReturnCode` on the step that
        finishes it (or fails). Stepping a finished integrator is a no-op that
        re-reports the code.
        """
        if self.retcode is not None:
            return self.retcode
        try:
            message = self._solver.step()
        except Exception as exc:  # noqa: BLE001 — reported as a return code
            self.retcode = _retcode_for_error(exc)
            self.message = str(exc)
            return self.retcode
        self._ts.append(float(self._solver.t))
        self._us.append(np.array(self._solver.y, dtype=float))
        if self.callbacks:
            self.callbacks(np.asarray([self._solver.t]), np.asarray(self._solver.y)[:, None])
        if self._solver.status == "finished":
            self.retcode = ReturnCode.Success
            self.message = "The solver successfully reached the end of the integration interval."
        elif self._solver.status == "failed":
            self.retcode = ReturnCode.Failure
            self.message = str(message or "solver step failed")
        return self.retcode

    def solve(self) -> Solution:
        """Run to completion from wherever the integrator stands, and return the
        accumulated :class:`Solution`. This is the spec's ``solve!``."""
        while self.retcode is None:
            self.step()
        return self.solution()

    def solution(self) -> Solution:
        """The trajectory accumulated so far, as a :class:`Solution`."""
        t = np.asarray(self._ts, dtype=float)
        y = np.stack(self._us, axis=1) if self._us else np.empty((len(self.vars), 0))
        return Solution(
            t=t,
            y=y,
            vars=list(self.vars),
            retcode=self.retcode if self.retcode is not None else ReturnCode.Terminated,
            message=self.message,
            nfev=int(getattr(self._solver, "nfev", 0)),
            njev=int(getattr(self._solver, "njev", 0)),
            nlu=int(getattr(self._solver, "nlu", 0)),
            precision=_integrator_precision(self.prob),
        )

    def __iter__(self) -> Integrator:
        return self

    def __next__(self) -> tuple[float, np.ndarray]:
        if self.retcode is not None:
            raise StopIteration
        self.step()
        if self.retcode is not None and self.retcode is not ReturnCode.Success:
            raise StopIteration
        return self.t, self.u


def _rhs_of(prob: EsmProblem) -> tuple[Callable, np.ndarray, list[str]]:
    """The compiled ``(rhs, u0, element names)`` a EsmProblem steps."""
    if prob.engine == "array" and prob.build is not None:
        build = prob.build
        return build.rhs_function, build.y0, list(build.elem_names)
    build_s = prob.scalar_build
    if build_s is None:
        # `bare assert` would vanish under -O; this is a real reachable state
        # (a state-free document whose SymPy lowering the interpreter-only body
        # defeated), so it gets a real error — carrying the construction-time
        # cause, which is the thing that actually explains it.
        cause = prob.scalar_build_error
        reason = (
            f"its SymPy compile did not finish ({type(cause).__name__}: {cause})"
            if cause is not None
            else "it has no compiled right-hand side"
        )
        raise SimulationError(
            f"init: this EsmProblem cannot be stepped (pathway {prob.engine!r}) "
            f"because {reason}. Run it with solve()."
        ) from cause
    if build_s.rhs_function is None:
        raise SimulationError(
            "init: this system has no ODE states to step (it is observed-only); "
            "sample its observed bodies with solve()."
        )
    return build_s.rhs_function, build_s.y0, list(build_s.state_names)


def initial_rhs(prob: EsmProblem) -> dict[str, float]:
    """The right-hand side ``prob`` integrates, evaluated once at the run's
    initial state under the problem's own compiler, keyed by state element name.

    Empty for a problem with no state. An evaluation the integrator would fail
    on (a non-finite derivative included) raises here as it does there.
    """
    if prob.engine == "scalar" and not prob.flat.state_variables:
        return {}
    rhs, y0, names = _rhs_of(prob)
    dy = _stepped_under_policy(rhs, policy_for(prob))(float(prob.tspan[0]), np.array(y0))
    return {name: float(value) for name, value in zip(names, dy, strict=True)}


def init(
    prob: EsmProblem,
    *,
    alg: str = DEFAULT_ALG,
    abstol: float | None = None,
    reltol: float | None = None,
    callback: Any = None,
    maxiters: int | None = None,
) -> Integrator:
    """Build a stepping :class:`Integrator` over ``prob`` (esm-libraries-spec §2.5.6).

    ``abstol`` / ``reltol`` resolve on the esm-spec §2.2.2 chain, exactly as
    :func:`solve`'s do: ``None`` (the default) means "not given", so the
    document's ``solver.abstol`` / ``solver.reltol`` are used, falling through
    per field to the binding defaults (``abstol`` 1e-6, ``reltol`` 1e-4). An
    explicit argument here wins outright. The chain runs wherever a document is
    integrated, so stepping honours the document as solving does.
    """
    _strip.refuse_stripped(prob, "init")
    return Integrator(
        prob, alg=alg, abstol=abstol, reltol=reltol, callback=callback, maxiters=maxiters
    )


def step(integrator: Integrator) -> ReturnCode | None:
    """Advance ``integrator`` one accepted step — the spec's ``step!``.

    Python has no ``!`` convention for a mutating function, so the bang is
    dropped; the function mutates its argument exactly as the Julia twin does.
    """
    return integrator.step()


def solve_all(integrator: Integrator) -> Solution:
    """Run ``integrator`` to completion — the spec's ``solve!``.

    Named ``solve_all`` rather than ``solve`` because Python cannot overload on
    argument type and :func:`solve` already names the EsmProblem-to-Solution verb.
    """
    return integrator.solve()


# --------------------------------------------------------------------------- #
# Ensembles (esm-libraries-spec §2.5.8)
# --------------------------------------------------------------------------- #


@dataclass
class EnsembleProblem:
    """A :class:`EsmProblem` plus a per-trajectory rewrite (esm-libraries-spec §2.5.8).

    This is the canonical form for a parameter sweep, Monte Carlo over declared
    distributions, and perturbed initial conditions::

        ens = EnsembleProblem(prob, lambda p, i: remake(p, p={"k1": ks[i]}))
        sols = solve(ens, trajectories=len(ks))

    ``rewrite(prob, i)`` returns the EsmProblem for trajectory ``i`` (0-based) —
    ordinarily via :func:`remake`, so the family shares one build. A rewrite
    that returns ``None`` runs the base EsmProblem unchanged.
    """

    prob: EsmProblem
    rewrite: Callable[[EsmProblem, int], EsmProblem | None] | None = None

    def problem_for(self, i: int) -> EsmProblem:
        """The EsmProblem for trajectory ``i``."""
        if self.rewrite is None:
            return self.prob
        made = self.rewrite(self.prob, i)
        return self.prob if made is None else made

    def solve(self, trajectories: int | None = None, **kwargs: Any) -> list[Solution]:
        """Solve the family, returning one :class:`Solution` per trajectory."""
        if trajectories is None:
            raise SimulationError(
                "solve: an EnsembleProblem needs trajectories=N — the rewrite is "
                "what varies per trajectory, so the family size is the caller's."
            )
        return [solve(self.problem_for(i), **kwargs) for i in range(int(trajectories))]


# --------------------------------------------------------------------------- #
# Named build-time reads (§5.8: observed_field is (prob, name) in all bindings)
# --------------------------------------------------------------------------- #


def _field_components(arrays: dict, scalars: dict) -> set[str]:
    """The distinct components owning a problem's build-time fields.

    A component is everything before a flattened name's final segment
    (``Sites.North`` for ``Sites.North.u``), and ``""`` for an unqualified one.
    :func:`observed_field` resolves a bare name only when this holds exactly
    one — see API_SPEC §5.8.
    """
    return {k.rsplit(".", 1)[0] if "." in k else "" for k in set(arrays) | set(scalars)}


def _static_data_parameter_fields(prob: EsmProblem) -> dict[str, np.ndarray]:
    build = prob.build or getattr(prob.segment_seed, "build", None)
    if build is None:
        return {}
    providers = prob.providers or {}
    return {
        field.name: np.asarray(build.input_arrays[field.name], dtype=float)
        for field in prob.flat.loader_fields
        if field.cadence == "const"
        and field.name in build.input_arrays
        and not _provider_is_discrete(providers.get(field.name))
    }


def observed_field(prob: EsmProblem, name: str):
    """Evaluate/read the state-free observed ``name`` at BUILD time through the
    EsmProblem's own graph — the const-geometry hoist already materialized it; this
    resolves the name against those products or a static data-fed parameter.
    Raises :class:`SimulationError` when the name has no build-time field.

    Resolution is the cross-binding rule of API_SPEC §5.8, in precedence order:

    1. **Exact hit** — ``name`` is a flattened field name (``Sites.North.u``).
    2. **Bare name** — ``name`` carries no ``.``, and the problem has exactly
       ONE component; it then resolves to the unique field with that tail.

    A bare name against a MULTI-component problem is refused, with every
    qualified candidate named, rather than bound to an arbitrary one.

    Two arguments in every binding (API_SPEC §5.8): build observability moved to
    a construction-time seam, so no caller has to thread a BuildInspection
    through to read a field back.
    """
    v = str(name)
    build = prob.build or getattr(prob.segment_seed, "build", None)
    if build is None:
        raise SimulationError(
            f"observed_field: this EsmProblem took the {prob.engine!r} pathway, which "
            f"has no build-time observed graph to read '{name}' from. Only the "
            f"array/PDE pathway materializes state-free observeds at build."
        )
    arrays = {**build.static_derived_rings, **_static_data_parameter_fields(prob)}
    scalars = build.static_observed_values

    def _lookup(key: str):
        if key in arrays:
            return np.asarray(arrays[key], dtype=float)
        if key in scalars:
            return float(scalars[key])
        return None

    got = _lookup(v)
    if got is None and "." not in v:
        # Bare spelling. It resolves only when the problem has exactly ONE
        # component (API_SPEC §5.8): with two mounted components a bare ``u``
        # designates ``Sites.North.u`` and ``Sites.South.u`` equally, and this
        # used to answer with whichever sorted first — a wrong value rather
        # than a refusal, which is the failure mode esm-spec §6.6.2 names as
        # specifically non-conforming for the same shape of lookup.
        matches = sorted(
            k for k in set(arrays) | set(scalars) if k.rsplit(".", 1)[-1] == v and "." in k
        )
        components = _field_components(arrays, scalars)
        if len(components) == 1:
            for k in matches:
                got = _lookup(k)
                if got is not None:
                    break
        elif matches:
            raise SimulationError(
                f"observed_field: '{name}' is a bare name and this EsmProblem has "
                f"{len(components)} components ({', '.join(sorted(components))}); "
                f"qualify it as one of: {', '.join(matches)}"
            )
    if got is None:
        # The hoist records WHY it dropped each unresolvable observed; a skip
        # cascades, so report the FIRST recorded failure (the root cause) along
        # with the requested name's own reason — without this the visible error
        # names whatever the caller happened to read, far from the defect.
        reasons = getattr(build, "static_skip_reasons", {}) or {}
        own = reasons.get(v)
        if own is None and "." not in v:
            for k in sorted(reasons):
                if "." in k and k.rsplit(".", 1)[-1] == v:
                    own = reasons[k]
                    break
        detail = ""
        if reasons:
            root_name = next(iter(reasons))
            detail = (
                f"; build-time hoist dropped {len(reasons)} observed(s), "
                f"first '{root_name}': {reasons[root_name]}"
            )
            if own is not None and own != reasons[root_name]:
                detail += f"; '{name}': {own}"
        raise SimulationError(
            f"observed_field: '{name}' is not a build-time-evaluable observed of "
            f"the EsmProblem (state-dependent, unresolved, or not an "
            f"observed at all){detail}"
        )
    return got
