"""
Type definitions for ESM Format using dataclasses.
"""

from __future__ import annotations

from dataclasses import dataclass, field, replace
from dataclasses import fields as _dataclass_fields
from enum import Enum
from typing import Any, Literal, Union

from .op_registry import by_category as _by_category

# ========================================
# 1. Expression Types
# ========================================


@dataclass
class ExprNode:
    """A node in an expression tree."""

    op: str = field(metadata={"kind": "scalar"})
    args: list[Expr] = field(default_factory=list, metadata={"kind": "expr_list"})
    wrt: str | None = field(
        default=None, metadata={"kind": "scalar"}
    )  # with respect to (for derivatives)
    dim: str | None = field(default=None, metadata={"kind": "scalar"})  # dimension information
    var: str | None = field(
        default=None, metadata={"kind": "scalar"}
    )  # integration variable name (for integral operator, JSON key "var")
    lower: Expr | None = field(
        default=None, metadata={"kind": "expr"}
    )  # lower integration bound (for integral operator)
    upper: Expr | None = field(
        default=None, metadata={"kind": "expr"}
    )  # upper integration bound (for integral operator)

    # Aggregate extensions (schema §ExpressionNode). None unless the op uses them.
    # The canonical Functional Aggregate Query op tag is "faq".
    output_idx: list[str | int] | None = field(default=None, metadata={"kind": "scalar"})
    expr: Expr | None = field(default=None, metadata={"kind": "expr"})
    reduce: str | None = field(
        default=None, metadata={"kind": "scalar"}
    )  # default "+"; names only the semiring ⊕ operator
    # Named semiring (⊕, ⊗) parameterizing the reduction (RFC §5.1). When present
    # it supersedes ``reduce``; absent ⇒ "sum_product" (today's semantics).
    semiring: str | None = field(default=None, metadata={"kind": "scalar"})
    # Each range value is EITHER a dense integer tuple ([start, stop] or
    # [start, step, stop]) OR an index-set reference {"from": <name>, "of": [...]}
    # resolved against the document ``index_sets`` registry (RFC §5.2).
    ranges: dict[str, list[int] | dict[str, Any]] | None = field(
        default=None, metadata={"kind": "canonical_nested"}
    )
    # Value-equality joins (RFC §5.3): an array of join clauses, each
    # ``{"on": [[left, right], ...]}`` naming key-column pairs. An inner
    # equi-join — a ⊗-product term is contributed only for index combinations
    # whose key columns are equal on every listed pair; an unmatched
    # combination contributes the additive identity 0̄. None ⇒ positional
    # einsum (factors combine by shared index name), exactly as today.
    join: list[dict[str, Any]] | None = field(default=None, metadata={"kind": "scalar"})
    # Boolean predicate restricting which index combinations contribute a
    # ⊗-product term (RFC §5.3 / §7.2). Combinations for which it is false
    # contribute 0̄. None ⇒ no filter.
    filter: Expr | None = field(default=None, metadata={"kind": "expr"})
    # Set semantics for an index-set-producing aggregate (RFC §5.5). Parsed for
    # schema completeness; data-derived index-set materialization is not part of
    # the M2 join work.
    distinct: bool | None = field(default=None, metadata={"kind": "scalar"})
    # Key expression for an index-set-producing aggregate (RFC §5.5): a scalar
    # integer naming each member the `distinct` node emits.
    key: Expr | None = field(default=None, metadata={"kind": "expr"})
    # makearray:
    regions: list[list[list[int]]] | None = field(
        default=None, metadata={"kind": "canonical_nested"}
    )
    values: list[Expr] | None = field(default=None, metadata={"kind": "expr_list"})
    # reshape:
    shape: list[int | str] | None = field(default=None, metadata={"kind": "canonical_nested"})
    # transpose:
    perm: list[int] | None = field(default=None, metadata={"kind": "canonical_nested"})
    # concat:
    axis: int | None = field(default=None, metadata={"kind": "scalar"})
    # broadcast:
    fn: str | None = field(default=None, metadata={"kind": "scalar"})
    # Node addressing (RFC §6.1): a node-local id by which a `kind:"derived"`
    # index set names its producer via `from_faq`.
    id: str | None = field(default=None, metadata={"kind": "scalar"})
    # Optional AUTHOR assertion on this node's cadence class — "const" |
    # "discrete" | "continuous" (CONFORMANCE_SPEC.md §5.7.6 rule 3). A
    # test/diagnostic hook that changes NO semantics: the dependency-partition
    # pass DERIVES every node's class from the data-dependency DAG and merely
    # errors when a present assertion disagrees. Nothing reads or rewrites it
    # here, so it is authored content that must round-trip — dropping it on load
    # disarmed that guard on every document this binding re-emitted, while Go,
    # TypeScript and Rust carried it. It has NO canonical wire slot, so a node
    # carrying it raises ``E_CANONICAL_UNSUPPORTED_FIELD`` (canonicalize.py's
    # derived ``_NON_EMISSIBLE_FIELDS``), which is what
    # ``tests/conformance/canonical/README.md`` requires.
    expect_cadence: str | None = field(default=None, metadata={"kind": "scalar"})
    # Named scalar attributes of an OPEN rewrite-target op (esm-spec §4.2): a
    # custom op such as ``godunov_hamiltonian`` carries its SCHEME PARAMETERS
    # here rather than in dedicated schema slots, and in a rewrite rule's
    # ``match`` an ``attrs.<key>`` whose value is a bare param name binds that
    # param to the matched literal (§9.6.1) — see
    # ``lower_expression_templates._match``, which already binds through this
    # object at the raw-JSON layer. Evaluable-core ops MUST NOT use it.
    # Dropping it on load lost a custom op's configuration outright. Likewise
    # non-emissible in canonical form.
    attrs: dict[str, Any] | None = field(default=None, metadata={"kind": "scalar"})
    # call (registered function invocation, see esm-spec §4.4 / §9.2):
    handler_id: str | None = field(default=None, metadata={"kind": "scalar"})
    # apply_expression_template (esm-spec §9.6): the referenced template's name.
    name: str | None = field(default=None, metadata={"kind": "scalar"})
    # const (inline literal): the carried value. Any JSON number or nested
    # array thereof. Used to thread const-array tables through the AST without
    # premature numeric collapse (notably as a template's sorted axis).
    # Written in canonical-number form (§5.5.3.1): ``[100.0, 0.5]`` -> ``[100, 0.5]``.
    value: Any | None = field(default=None, metadata={"kind": "canonical_nested"})
    # const (esm 1.2.0): the declared unit ``value`` is in. A unit-bearing
    # constant has that dimension and exact scale in dimensional analysis
    # (esm-spec §4.8.5); legal on no other op.
    units: str | None = field(default=None, metadata={"kind": "scalar"})
    # Load provenance, never on the wire: the name of the template whose
    # ``apply_expression_template`` expansion this node is the root of, set when
    # the load expands a component's references. The elementwise lift (esm-spec
    # §9.6.11, ``elementwise_lift.py``) applies only to such a node, so a shaped
    # read an author wrote by hand is never lifted. Read from a private key the
    # schema refuses in an authored document; not part of node equality.
    template_origin: str | None = field(
        default=None,
        compare=False,
        repr=False,
        metadata={"kind": "internal", "wire": "__esm_template_origin"},
    )
    # Load provenance, never on the wire: at the root of the expansion of a call
    # whose definition has a unit expression (esm-spec §9.6.1 `units`, esm
    # 2.4.0), what unit analysis needs to type the call without the reference —
    # ``{"name", "defines", "params", "bindings", "units", "fixed"}`` (raw JSON;
    # ``bindings`` the call's expanded operands, esm-spec §9.6.12 "Units"). Not
    # part of node equality.
    template_call: dict[str, Any] | None = field(
        default=None,
        compare=False,
        repr=False,
        metadata={"kind": "internal", "wire": "__esm_template_call"},
    )
    # Load provenance, never on the wire: at the root of an expansion, the
    # declared shape of each shaped variable a binding of a parameter the body
    # never names (``operator_param_unread``) reads in a value position, as
    # ``[name, shape]`` pairs. The expansion drops such a binding, but where the
    # application is lifted for another argument it is still read at the cell,
    # so its index sets must be among the result's (esm-spec §9.6.11); the
    # elementwise lift checks them here. Not part of node equality.
    template_dead_shapes: list[list[Any]] | None = field(
        default=None,
        compare=False,
        repr=False,
        metadata={"kind": "internal", "wire": "__esm_template_dead_shapes"},
    )

    # Load provenance, never on the wire: at the root of an expansion, the
    # reference it was expanded from (raw JSON), which a save writes while the
    # node is still that expansion (``saved_calls.py``). Not part of node equality.
    template_source: dict[str, Any] | None = field(
        default=None,
        compare=False,
        repr=False,
        metadata={"kind": "internal", "wire": "__esm_template_source"},
    )

    # Load provenance, never on the wire: the reference of each operand that is
    # the literal one expanded to, by the operand's position (``args/0``,
    # ``expr``), for a save as ``template_source`` is. Not part of node equality.
    template_literals: dict[str, dict[str, Any]] | None = field(
        default=None,
        compare=False,
        repr=False,
        metadata={"kind": "internal", "wire": "__esm_template_literals"},
    )

    # Load provenance, never on the wire: this ``const``, ``reshape`` or
    # array-valued ``faq`` node came into an expansion as (part of) the binding of
    # a parameter. Read there as a value, a ``faq`` makes the application
    # elementwise and the others are refused, while an array the template's own
    # body holds stands for what it is (esm-spec §9.6.11). Not part of node equality.
    template_argument: bool | None = field(
        default=None,
        compare=False,
        repr=False,
        metadata={"kind": "internal", "wire": "__esm_template_argument"},
    )

    # Provenance of a power whose exponent became literal during template expansion.
    substituted_exponent: bool | None = field(
        default=None,
        compare=False,
        repr=False,
        metadata={"kind": "internal", "wire": "__esm_substituted_exponent"},
    )
    # Scope and value markers for shared operands introduced by AST transforms.
    share_operands: bool | None = field(
        default=None,
        compare=False,
        repr=False,
        metadata={"kind": "internal", "wire": "__esm_share_operands"},
    )
    shared_operand: bool | None = field(
        default=None,
        compare=False,
        repr=False,
        metadata={"kind": "internal", "wire": "__esm_shared_operand"},
    )

    def __getstate__(self) -> dict[str, Any]:
        """Serialize declared AST fields, excluding process-local evaluator caches."""
        state = self.__dict__
        if state.keys() <= _EXPR_FIELD_NAMES:
            return state
        return {name: getattr(self, name) for name in _EXPR_WIRE_ORDER}

    def __str__(self) -> str:
        """The expression as Typst math (``print_math`` under its own names)."""
        from ._show import show_expr

        return show_expr(self)


class AppliedName(str):
    """A bare name that a definition application expanded to (``id(x)`` with
    ``id(p) = p``). Equal to the plain name everywhere; the elementwise lift
    reads from it what an :class:`ExprNode` at the root of an expansion
    carries (``template_origin`` and ``template_dead_shapes``), and a save its
    ``template_source``."""

    template_origin: str
    template_dead_shapes: list[list[Any]] | None
    template_source: dict[str, Any] | None

    @classmethod
    def mark(
        cls,
        name: str,
        origin: str,
        dead: list[list[Any]] | None,
        source: dict[str, Any] | None = None,
    ) -> AppliedName:
        marked = cls(name)
        marked.template_origin = origin
        marked.template_dead_shapes = dead
        marked.template_source = source
        return marked

    def carry_to(self, value: Any) -> Any:
        """``value``, the expression this name was rewritten to, as the
        expansion of the same application."""
        if isinstance(value, str):
            return self.mark(
                value, self.template_origin, self.template_dead_shapes, self.template_source
            )
        if isinstance(value, ExprNode):
            return replace(
                value,
                template_origin=self.template_origin,
                template_dead_shapes=self.template_dead_shapes,
                template_source=self.template_source,
            )
        return value


def is_named_transform(transform: Any) -> bool:
    """Whether a ``variable_map`` ``transform`` is one of the named transforms
    rather than an Expression (esm-spec §10.4). An application that expanded to
    a bare name is an Expression."""
    return isinstance(transform, str) and not isinstance(transform, AppliedName)


#: An expression (esm-spec §4): a numeric literal (``int`` or ``float``), a
#: variable or parameter reference (``str``), or an operator node
#: (:class:`ExprNode`) whose ``args`` are themselves expressions.
Expr = Union[int, float, str, ExprNode]


# ---------------------------------------------------------------------------
# ExprNode wire codec — the SINGLE declaration site for how each ExprNode field
# maps to/from JSON. ``parse._parse_expression``, ``serialize._serialize_expression``
# and ``expr_walk`` all read this, and ``canonicalize`` derives its non-emissible
# set from the same ``dataclasses.fields(ExprNode)``. Adding a field therefore
# means editing ONLY the dataclass above (its ``field(metadata=...)`` plus a slot
# in the authored wire order below); the import-time check fails closed if the
# two drift.
#
# Per-field metadata (attached on the dataclass fields above):
#   "wire": JSON key on the wire (defaults to the Python field name; only
#           ``template_origin`` differs — private key ``__esm_template_origin``).
#   "kind": codec class —
#       "scalar"           plain JSON passthrough (str/num/bool/list/dict data)
#       "expr"             one nested Expression, (de)serialized recursively
#       "expr_list"        a list of nested Expressions
#       "canonical_nested" integer descriptor array canonicalized on emit
#       "internal"         load-time annotation: parsed from its private key,
#                          never emitted
# ---------------------------------------------------------------------------

# Authored WIRE ORDER of ExprNode fields — the exact key order emitted by
# ``_serialize_expression`` and pinned BYTE-FOR-BYTE by the cross-language golden
# fixtures. This tuple pins ORDER only; each field's wire key and codec kind
# live in its metadata.
_EXPR_WIRE_ORDER: tuple[str, ...] = (
    "op",
    "args",
    "wrt",
    "dim",
    "var",
    "lower",
    "upper",
    "output_idx",
    "expr",
    "reduce",
    "semiring",
    "ranges",
    "join",
    "filter",
    "distinct",
    "key",
    "regions",
    "values",
    "shape",
    "perm",
    "axis",
    "fn",
    "id",
    "expect_cadence",
    "attrs",
    "handler_id",
    "name",
    "value",
    "units",
    "template_origin",
    "template_call",
    "template_dead_shapes",
    "template_source",
    "template_literals",
    "template_argument",
    "substituted_exponent",
    "share_operands",
    "shared_operand",
)

_EXPR_FIELD_NAMES = frozenset(_EXPR_WIRE_ORDER)

#: The ExprNode fields that annotate a node rather than parameterize its op: its
#: identity (``id``) and an assertion about it (``expect_cadence``).
NODE_ANNOTATION_KEYS = frozenset({"id", "expect_cadence"})

#: ExprNode fields ALWAYS emitted (never omitted when None/empty); every other
#: field omits when its value is None.
_EXPR_REQUIRED_FIELDS = frozenset({"op", "args"})

#: Codec kinds whose value is (or contains) nested child Expressions.
_EXPR_CHILD_KINDS = frozenset({"expr", "expr_list"})


def _build_expr_wire_spec() -> tuple[tuple[str, str, str, bool], ...]:
    """Return ``(field_name, wire_key, kind, required)`` for every ExprNode
    field in wire-emit order, derived from the field metadata.

    Fail-closed: every dataclass field must appear exactly once in
    ``_EXPR_WIRE_ORDER`` and carry a ``kind`` — so adding a field without giving
    it a wire slot / codec raises here at import rather than silently dropping it
    from the wire (the keystone this codec exists to protect).
    """
    by_name = {f.name: f for f in _dataclass_fields(ExprNode)}
    if set(_EXPR_WIRE_ORDER) != set(by_name):
        missing = sorted(set(by_name) - set(_EXPR_WIRE_ORDER))
        extra = sorted(set(_EXPR_WIRE_ORDER) - set(by_name))
        raise RuntimeError(
            f"ExprNode wire spec drift: fields missing a wire slot={missing}; "
            f"wire slots with no field={extra}"
        )
    spec: list[tuple[str, str, str, bool]] = []
    for name in _EXPR_WIRE_ORDER:
        meta = by_name[name].metadata
        kind = meta["kind"]  # KeyError => a field lacks a codec kind (fail closed)
        wire = meta.get("wire", name)
        spec.append((name, wire, kind, name in _EXPR_REQUIRED_FIELDS))
    return tuple(spec)


#: ``(field_name, wire_key, kind, required)`` in wire-emit order — driven by
#: parse/serialize.
EXPR_WIRE_SPEC: tuple[tuple[str, str, str, bool], ...] = _build_expr_wire_spec()

#: ``(field_name, kind)`` for the child-bearing fields only, in canonical visit
#: order (args, then the single-expr slots, then values) — the
#: ONE child-field declaration ``expr_walk`` reads.
EXPR_CHILD_SPEC: tuple[tuple[str, str], ...] = tuple(
    (name, kind) for name, _wire, kind, _req in EXPR_WIRE_SPEC if kind in _EXPR_CHILD_KINDS
)


# The canonical Functional Aggregate Query op tag.
AGGREGATE_OPS: tuple[str, ...] = ("faq",)


def is_aggregate_op(op: Any) -> bool:
    """True if ``op`` is the ``faq`` node tag."""
    return op in AGGREGATE_OPS


# Ops whose presence anywhere in an expression routes the model to the NumPy
# array simulation path (the SymPy/lambdify path is scalar-only). Shared by
# flatten's equation classification and numpy_interpreter's containment check
# so the set is defined exactly once.
#
# DERIVED from the canonical op registry so it cannot drift: the ``array``
# category (faq/makearray/index/broadcast/reshape/transpose/concat).
ARRAY_OPS = _by_category("array")


@dataclass
class Equation:
    """Mathematical equation with left and right hand sides."""

    lhs: Expr
    rhs: Expr
    _comment: str | None = None
    # As ``ExprNode.template_literals``, for ``lhs`` and ``rhs``.
    _template_literals: dict[str, dict[str, Any]] | None = field(
        default=None, repr=False, compare=False
    )

    def __str__(self) -> str:
        """The equation as Typst math (``print_math`` under its own names)."""
        from ._show import show_equation

        return show_equation(self.lhs, self.rhs)


@dataclass
class AffectEquation:
    """Equation that affects a variable (assignment-like)."""

    lhs: str  # variable name being affected
    rhs: Expr  # expression to compute


# ========================================
# 2. Model Components
# ========================================


@dataclass
class Distribution:
    """A parameter's value drawn from a probability distribution (esm-spec
    §5.4 / §6.3). The closed set is ``normal`` / ``lognormal`` / ``uniform``;
    a binding implements exactly these and rejects anything else.

    Univariate when the location parameter (``mean`` / ``mu`` / ``low``) is a
    number, multivariate when it is an array — in which case the parameter's
    ``shape`` must agree and ``cov`` gives the full covariance matrix. The
    location/spread slots are spelled per kind (``mean``/``std`` for normal,
    ``mu``/``sigma`` for lognormal, ``low``/``high`` for uniform) and only the
    slots belonging to ``kind`` are ever populated or emitted.

    WHEN the value is drawn is decided by the parameter's ``update``, and that
    is the whole difference between the two uses: with NO update it is sampled
    once at setup (the uncertainty-quantification / ensemble case); with
    ``update.kind == "wiener"`` it is resampled every step with sqrt(dt) scaling
    (the stochastic-process case that makes the model an SDE).
    """

    kind: Literal["normal", "lognormal", "uniform"]
    # normal
    mean: float | list[float] | None = None
    std: float | list[float] | None = None
    # lognormal (both spreads are on the LOG scale)
    mu: float | list[float] | None = None
    sigma: float | list[float] | None = None
    # uniform (independent by construction — no covariance form)
    low: float | list[float] | None = None
    high: float | list[float] | None = None
    # Symmetric positive-semidefinite covariance matrix, row-major. Shared by
    # normal and lognormal; mutually exclusive with std / sigma. This is how the
    # format encodes CORRELATED noise: one vector-valued parameter with a `cov`.
    cov: list[list[float]] | None = None


@dataclass
class DataSourceBinding:
    """Binds a parameter to ONE variable of a ``data_sources`` entry (esm-spec
    §8.5). It carries no ``units``: the units are the parameter's own, declared
    once on the parameter.

    ``select`` overrides the source-level default for this parameter only, which
    is how a full-grid field and a prefix of it are both read from one
    ``file_variable`` without either being sliced by the consumer.
    """

    file_variable: str
    # Multiplicative factor reaching the parameter's declared units: a plain
    # number, a reference string, or a full Expression AST (§4). All three are
    # `Expression` — spelling the field `oneOf: [number, Expression]` (0.x) was
    # unsatisfiable for every plain factor, since a number matches both branches.
    unit_conversion: Expr | None = None
    codes: dict[str, Any] | None = None
    select: dict[str, Any] | None = None
    # DEPRECATED (esm-spec §8.3, §8.5.1; removed at esm 3.0.0): 1 or 2, kept
    # and emitted as written. The record shape says how many records the
    # parameter receives; a written value may only restate it. None when the
    # document does not set it on this binding.
    records_per_sample: int | None = None
    description: str | None = None
    reference: Reference | None = None


@dataclass
class FunctionalUpdate:
    """A registered handler computing a parameter's new value when its update
    fires (esm-spec §5.4). It lives ON the parameter it writes, so it needs no
    write list: ``read_vars`` / ``read_params`` name what the handler reads and
    ``config`` carries its static configuration.
    """

    handler_id: str
    read_vars: list[str] = field(default_factory=list)
    read_params: list[str] = field(default_factory=list)
    config: dict[str, Any] = field(default_factory=dict)


@dataclass
class ParameterUpdate:
    """One rule declaring WHEN a parameter refreshes and WHAT from (esm-spec
    §5.4). Six kinds, and this single dataclass carries the union of their
    slots — only those belonging to ``kind`` are ever populated or emitted.

    ``wiener`` is a driving stochastic process: it takes no value form (it
    resamples the parameter's own ``distribution``) and requires one. The other
    five each take EXACTLY ONE value form — ``expression``, ``from_source``
    (wire key ``from``), or ``handler``.

    ``schedule`` fires at preset ``times`` and/or every ``interval``;
    ``condition`` at the end of any step where ``when`` is true; ``crossing``
    when ``when`` crosses zero (located by root-finding); ``data`` when the
    named ``data_sources`` entry advances a record; ``remesh`` on a
    mesh-topology change. ParameterUpdate is also the SOLE seed of the DISCRETE
    cadence class (CONFORMANCE_SPEC §5.7.2).
    """

    kind: Literal["wiener", "schedule", "condition", "crossing", "data", "remesh"]
    # schedule: at least one of `times` / `interval` is required.
    times: list[float] | None = None
    interval: float | None = None
    initial_offset: float | None = None
    # condition / crossing: the trigger expression.
    when: Expr | None = None
    # crossing: which crossings count — "up" | "down" | "any" (default "any").
    direction: str | None = None
    # data: the `data_sources` key whose record advance drives the refresh.
    # MUST resolve (`data_source_undefined`).
    source: str | None = None
    # remesh: the remesh hook driving the refresh; absent => any remesh event.
    hook: str | None = None
    # The three value forms — exactly one, for every kind except `wiener`.
    expression: Expr | None = None
    from_source: DataSourceBinding | None = None  # wire key "from"
    handler: FunctionalUpdate | None = None


@dataclass
class ModelVariable:
    """A variable in a mathematical model — either an ``unknown`` the solver
    solves for, or a ``parameter`` supplied to it. There is no third kind.

    Everything else a solver needs is DERIVED, never declared, and
    :mod:`earthsci_ast.classification` is the one place that derivation lives:
    whether an unknown is an ODE state, observed or algebraic follows from the
    model's EQUATIONS (there is no ``expression`` field on a variable), and
    whether a parameter is Brownian, discrete, sampled or constant follows from
    its ``distribution`` and ``update``.
    """

    type: Literal["unknown", "parameter"]
    units: str | None = None
    default: Any | None = None
    default_units: str | None = None
    description: str | None = None
    # Arrayed-variable shape: ordered index-set names drawn from the
    # document-scoped ``index_sets`` registry (RFC semiring-faq-unified-ir §5.2).
    # None means scalar. REQUIRED for a parameter whose update is `schedule`,
    # `data` or `remesh` — such a parameter is a buffer whose extent is fixed at
    # setup and refilled on a discrete cadence.
    shape: list[str] | None = None
    # Staggered-grid location tag (e.g. "cell_center", "edge_normal",
    # "vertex"). None means no explicit staggering. See RFC §10.2.
    location: str | None = None
    # Floating-point precision of THIS variable and of the arithmetic over it,
    # overriding the document-wide ``domain.element_type`` (esm-spec §11.3.1).
    # ``"Float32"`` | ``"Float64"``; None means the document's. Carried because a
    # recurrence's CARRIED value is a cell of the variable being defined, so it
    # must be rounded to this precision at every cell of the fold rather than
    # once when the finished array is read (CONFORMANCE_SPEC §5.19.3a) -- and a
    # binding that dropped the declaration folded a `real*4` document in binary64
    # and produced a BETTER answer than the reference it was checked against,
    # which is the failure mode hardest to notice.
    element_type: str | None = None
    # Parameter-only. Mutually exclusive with `default`.
    distribution: Distribution | None = None
    # Parameter-only: EITHER one rule, OR an ordered list of >= 2 applied in
    # DECLARATION ORDER wherever more than one trigger fires (so a later rule's
    # `expression` sees the earlier rule's result). The list form exists because
    # collapsing parameter mutation onto the parameter must not cost
    # expressiveness events had — before 1.0.0 any number of events could write
    # one parameter. A single rule is always the object form; a one-element list
    # is invalid, so the representation of any update set is unique. Absent means
    # the parameter never changes after setup.
    update: ParameterUpdate | list[ParameterUpdate] | None = None
    # Lower and upper bound on the value (esm-spec §6.3.2, esm 2.1.0): a number
    # in ``units``, the name of another variable, or (Q-151) an expression,
    # whose references are read in this model's scope like its equations'.
    # Kept exactly as authored so a number stays a number, a reference a string
    # and an expression an expression on emit. None means unbounded on that side.
    lb: float | int | str | ExprNode | None = None
    ub: float | int | str | ExprNode | None = None


@dataclass
class Placeholder:
    """An operator model's declaration of ``_var`` (esm-spec §6.4): its index
    sets, in order."""

    shape: list[str]
    description: str | None = None


@dataclass
class Model:
    """A mathematical model containing variables and equations."""

    name: str
    variables: dict[str, ModelVariable] = field(default_factory=dict)
    equations: list[Equation] = field(default_factory=list)
    metadata: dict[str, Any] = field(default_factory=dict)
    # A subsystem is a child Model. From 1.0.0 a data source is NOT a component
    # and can no longer be mounted here; ref subsystems are raw {"ref": ...}
    # dicts until resolve_subsystem_refs replaces them in place.
    subsystems: dict[str, Model] = field(default_factory=dict)
    # Boundary conditions are not a declared model concern: there is no `bc` op
    # and no `boundary_conditions` field. BCs are baked into the discretization
    # rewrite rules' `makearray` bodies (esm-spec §9.6.8); nothing to store here.
    # Model-level default numerical tolerance for inline tests (esm-spec §6.6).
    tolerance: Tolerance | None = None
    # Inline validation tests (esm-spec §6.6).
    tests: list[Test] = field(default_factory=list)
    # Inline illustrative analyses (esm-spec §6.7).
    analyses: list[Analysis] = field(default_factory=list)
    # Initialization-only equations (hold at t=0) and solver guesses (gt-ebuq).
    initialization_equations: list[Equation] = field(default_factory=list)
    guesses: dict[str, float | Expr] = field(default_factory=dict)
    # MTK system-kind discriminator: "ode" (default), "nonlinear", "sde" ("pde" is
    # deprecated at esm 2.4.0: kept as written, treated as absent).
    system_kind: str | None = None
    # Of an operator model: the declaration of `_var` (esm-spec §6.4, "Axes of `_var`").
    placeholder: Placeholder | None = None
    # Events owned by this model (schema nests events inside components; the
    # flat EsmFile.events view aggregates these same objects for consumers).
    continuous_events: list[ContinuousEvent] = field(default_factory=list)
    discrete_events: list[DiscreteEvent] = field(default_factory=list)
    # Component-level citation / notes (schema `Model.reference`).
    reference: Reference | None = None


@dataclass
class Species:
    """A chemical species in a reaction system."""

    name: str
    units: str | None = None
    default: float | None = None
    default_units: str | None = None
    description: str | None = None
    formula: str | None = None  # Chemical formula
    constant: bool | None = None  # Reservoir species (held-fixed, no ODE)


@dataclass
class Parameter:
    """A parameter for reaction systems.

    Carries the same value machinery as a model `parameter` (schema
    `$defs/Parameter`): a fixed `default` (``value`` here) OR a `distribution`,
    plus an optional `update` saying when it refreshes and what from, and a
    `shape` naming the index sets an arrayed parameter is declared over.
    """

    name: str
    value: float | Expr
    units: str | None = None
    default_units: str | None = None
    description: str | None = None
    uncertainty: float | None = None
    # None means scalar. REQUIRED by the schema for a parameter whose `update`
    # is `schedule` / `data` / `remesh` — such a parameter is a buffer whose
    # extent is fixed at setup and refilled on a discrete cadence.
    shape: list[str] | None = None
    # Mutually exclusive with `value` (the wire's `default`).
    distribution: Distribution | None = None
    # EITHER one rule OR an ordered list of >= 2, applied in declaration order.
    # An `update` block is the ONLY channel binding a parameter to a data source
    # (esm-spec §5.4): dropping it turns a data-driven parameter into a constant.
    update: ParameterUpdate | list[ParameterUpdate] | None = None


@dataclass
class Reaction:
    """A chemical reaction."""

    name: str
    id: str | None = None
    # species -> coefficient. Values may be `int` or `float`: v0.2.x permits
    # fractional stoichiometries (e.g. `0.87 CH2O`). Parser preserves the
    # original JSON numeric type; serializer emits `int` for integer-valued
    # coefficients to keep integer fixtures byte-identical across round-trips.
    #
    # A species the document lists more than once on one side appears once
    # here, with its coefficients summed in listed order; the entries as
    # authored are kept in `substrate_entries` / `product_entries`.
    reactants: dict[str, int | float] = field(default_factory=dict)
    products: dict[str, int | float] = field(default_factory=dict)
    rate_constant: float | Expr | None = None
    conditions: dict[str, Any] = field(default_factory=dict)
    # Per-reaction citation or notes (schema `Reaction.reference`, esm-spec §7.3).
    reference: Reference | None = None
    # True when the document SPELLED a `name`. The schema makes `id` required
    # and `name` an optional human-readable label; parsing defaults `name` to
    # `id` for the convenience of every downstream consumer, so without this
    # flag re-emit could not tell an authored `name` from the default and
    # invented a `name` key the author never wrote.
    name_authored: bool = True
    # The substrate / product entries as the document listed them, in order,
    # repeats kept: `[("A", 1), ("A", 1)]` for `A + A`. The mass-action rate
    # law has one factor per ENTRY (esm-libraries-spec §4.6.2), which the
    # `reactants` / `products` maps cannot express. None for a reaction built
    # in code; `Reaction.substrate_list()` / `product_list()` then fall back to
    # the maps, and they also fall back when the maps were edited after parse.
    substrate_entries: list[tuple[str, int | float]] | None = None
    product_entries: list[tuple[str, int | float]] | None = None

    def substrate_list(self) -> list[tuple[str, int | float]]:
        """The substrate entries in listed order, repeats kept."""
        return _ordered_entries(self.substrate_entries, self.reactants)

    def product_list(self) -> list[tuple[str, int | float]]:
        """The product entries in listed order, repeats kept."""
        return _ordered_entries(self.product_entries, self.products)


def _ordered_entries(
    entries: list[tuple[str, int | float]] | None, summed: dict[str, int | float]
) -> list[tuple[str, int | float]]:
    """The authored entries when they still sum to the species map, otherwise
    the map's own items (the map is the source of truth once edited)."""
    if entries is not None and _sum_entries(entries) == summed:
        return list(entries)
    return list(summed.items())


def _sum_entries(entries: list[tuple[str, int | float]]) -> dict[str, int | float]:
    """Collapse entries to a species map, summing a repeated species' coefficients
    in listed order."""
    out: dict[str, int | float] = {}
    for species, coeff in entries:
        out[species] = out[species] + coeff if species in out else coeff
    return out


@dataclass
class ReactionSystem:
    """A system of chemical reactions."""

    name: str
    species: list[Species] = field(default_factory=list)
    parameters: list[Parameter] = field(default_factory=list)
    reactions: list[Reaction] = field(default_factory=list)
    constraint_equations: list[Equation] = field(default_factory=list)
    subsystems: dict[str, ReactionSystem] = field(default_factory=dict)
    # Component-level default numerical tolerance for inline tests (esm-spec §6.6).
    tolerance: Tolerance | None = None
    # Inline validation tests (esm-spec §6.6).
    tests: list[Test] = field(default_factory=list)
    # Inline illustrative analyses (esm-spec §6.7).
    analyses: list[Analysis] = field(default_factory=list)
    # Events owned by this reaction system (schema nests events inside
    # components; the flat EsmFile.events view aggregates these same objects).
    continuous_events: list[ContinuousEvent] = field(default_factory=list)
    discrete_events: list[DiscreteEvent] = field(default_factory=list)
    # Component-level citation / notes (schema `ReactionSystem.reference`).
    reference: Reference | None = None


# ========================================
# 2b. Inline Tests, Analyses, and Plots (esm-spec §6.6 / §6.7)
# ========================================


@dataclass
class Tolerance:
    """Numerical comparison tolerance. abs and/or rel may be set; an assertion
    passes when any set bound is satisfied."""

    abs: float | None = None
    rel: float | None = None


@dataclass
class Solver:
    """Document-scoped, OPTIONAL solver hints (esm-spec §2.2).

    Numerics the document knows about *itself*, which each binding maps to its
    own integrator. Every field is ADVISORY: a binding may ignore any or all of
    them and still conform.

    Advisory governs the MECHANISM, never the OUTCOME. A binding that ignores
    every field and still converges conforms; the CONFORMANCE_SPEC §5.9
    requirement to integrate successfully and agree within the error band is
    untouched by this block and is not excused by it.

    ``abstol`` / ``reltol`` are INTEGRATION tolerances and are a different
    quantity from :class:`Tolerance`, which is what an assertion is COMPARED at
    (esm-spec §6.6.4). They resolve on independent chains; neither substitutes
    for the other.
    """

    stiffness: str | None = None
    abstol: float | None = None
    reltol: float | None = None
    splitting: str | None = None
    # A reference to a run-configuration document (esm-spec §2.2.6), held as
    # authored; :func:`~earthsci_ast.solver.solver_external_location` resolves it.
    external: str | None = None
    # The run interval the document asks for (esm-spec §2.2.7), held as
    # authored; :func:`~earthsci_ast.solver.resolve_time_span` converts it.
    time_span: SolverTimeSpan | None = None


@dataclass
class SolverTimeSpan:
    """``solver.time_span``: the interval a document is meant to be simulated over.

    Each bound is held EXACTLY as authored (esm-spec §2.2.4 requirement 2): a
    number in the document's time units (seconds of the independent variable),
    or an RFC 3339 UTC timestamp string (``...Z``), which means seconds from the
    document's time origin. :func:`~earthsci_ast.solver.resolve_time_span`
    converts both to binary64 seconds (§2.2.7); the converted value is never
    written back into the document.
    """

    start: float | int | str
    end: float | int | str


@dataclass
class TimeSpan:
    """Simulation time interval expressed in the component's time units."""

    start: float
    end: float


@dataclass
class Assertion:
    """A (variable, time, expected) check used inside a Test (esm-spec §6.6).

    The default form samples a scalar state. The §6.6.5 PDE forms add:

    - ``coords`` — point-sample an array state at physical coordinates.
    - ``reduce`` — collapse the variable's spatial field to a scalar
      (``L2_error`` / ``Linf_error`` against ``reference``, or the pure
      collapsers ``mean`` / ``max`` / ``min``).
    - ``reference`` — the analytic reference for the error reductions:
      an inline Expression AST, or a ``{"type": "from_file", …}`` dict
      carried verbatim.

    Mirrors the Julia binding's ``Assertion`` (types.jl); ``coords`` and
    ``reduce`` are mutually exclusive per the schema.
    """

    variable: str
    time: float
    expected: float
    tolerance: Tolerance | None = None
    coords: dict[str, float] | None = None
    reduce: str | None = None
    reference: Any | None = None
    expression: Expr | None = None


@dataclass
class Test:
    """Inline validation test for a Model or ReactionSystem."""

    id: str
    time_span: TimeSpan
    assertions: list[Assertion] = field(default_factory=list)
    description: str | None = None
    initial_conditions: dict[str, float] = field(default_factory=dict)
    parameter_overrides: dict[str, float] = field(default_factory=dict)
    tolerance: Tolerance | None = None
    # Raw §9.7.2 import entries injected into the ENCLOSING component's scope
    # for THIS test's run only (esm-spec §9.7.10 form C / §6.6.6): the
    # discretization a discretization-agnostic PDE leaf is lowered under in the
    # per-test ephemeral build. Authored per-run config — a peer of
    # `parameter_overrides` — so unlike a component's own imports it DOES
    # survive `parse → emit`. Empty for a non-PDE / agnostic-free test.
    expression_template_imports: list[Any] = field(default_factory=list)


@dataclass
class PlotAxis:
    """Axis specification for a plot."""

    variable: str
    label: str | None = None


@dataclass
class PlotValue:
    """Scalar value derived from a trajectory (e.g., for heatmap color)."""

    variable: str
    at_time: float | None = None
    reduce: str | None = None  # "max" | "min" | "mean" | "integral" | "final"


@dataclass
class PlotSeries:
    """Single named series for multi-series line or scatter plots."""

    name: str
    variable: str


@dataclass
class Plot:
    """A plot specification associated with an analysis."""

    id: str
    type: str  # "line" | "scatter" | "heatmap"
    x: PlotAxis
    y: PlotAxis
    description: str | None = None
    value: PlotValue | None = None
    series: list[PlotSeries] = field(default_factory=list)


@dataclass
class SweepRange:
    """Generated range of parameter values."""

    start: float
    stop: float
    count: int
    scale: str | None = None  # "linear" | "log"


@dataclass
class SweepDimension:
    """One axis of a parameter sweep; exactly one of values or range is set."""

    parameter: str
    values: list[float] | None = None
    range: SweepRange | None = None


@dataclass
class ParameterSweep:
    """Parameter sweep specification (currently only Cartesian)."""

    type: str  # "cartesian"
    dimensions: list[SweepDimension] = field(default_factory=list)


@dataclass
class Analysis:
    """Inline illustrative analysis of how to run a component."""

    id: str
    time_span: TimeSpan
    description: str | None = None
    # Scalar initial-value overrides for this analysis run, keyed by state-variable
    # name. A component's initial fields are declared with `ic` op equations in the
    # model (esm-spec §11.4); this map overrides their scalar values for this run.
    initial_state: dict[str, float] | None = None
    parameters: dict[str, float] = field(default_factory=dict)
    parameter_sweep: ParameterSweep | None = None
    plots: list[Plot] = field(default_factory=list)
    # esm-spec §9.7.10 form C: raw §9.7.2 import entries naming the
    # discretization this analysis runs under. Retained (not consumed at load)
    # so the field survives round-trip, mirroring Test.expression_template_imports.
    expression_template_imports: list[Any] = field(default_factory=list)


# ========================================
# 3. Event System
# ========================================


@dataclass
class ContinuousEvent:
    """An event that occurs when a condition becomes true during continuous
    evolution. Affects UNKNOWNS ONLY (esm-spec §5.5); a parameter that changes on
    a zero crossing declares `update: {kind: "crossing", ...}` on itself."""

    name: str
    conditions: list[Expr] = field(default_factory=list)  # Changed from single condition to array
    affects: list[AffectEquation] = field(default_factory=list)
    affect_neg: list[AffectEquation] | None = (
        None  # Added: affects for negative-going zero crossings
    )
    # Which side of the root the event lands on (esm-spec §5.2); ``None`` when
    # the document does not say, which means "left". Kept as authored so an
    # explicit "left" survives load -> save.
    root_find: Literal["left", "right"] | None = None
    reinitialize: bool = False  # Added: whether to reinitialize after event
    priority: int = 0
    description: str | None = None  # Added: optional description


@dataclass
class DiscreteEventTrigger:
    """Trigger condition for a discrete event."""

    type: Literal["condition", "periodic", "preset_times"]
    value: float | Expr | str  # time value, condition expression, or external identifier
    # `periodic` only: offset from t=0 for the first firing (schema default 0).
    # None means the document did not spell one.
    initial_offset: float | None = None


@dataclass
class DiscreteEvent:
    """An event that occurs at discrete time points.

    Affects UNKNOWNS ONLY (esm-spec §5.5). A parameter that changes at
    discrete times declares that in its own ``update`` block
    (:class:`ParameterUpdate`), not here.
    """

    name: str
    trigger: DiscreteEventTrigger
    affects: list[AffectEquation] = field(default_factory=list)
    priority: int = 0
    # None means the document did not spell one (schema default: false). An
    # EXPLICIT `false` is kept distinct from absence so it survives re-emit;
    # every consumer wants the boolean, so read it through `reinitializes`.
    reinitialize: bool | None = None
    description: str | None = None

    @property
    def reinitializes(self) -> bool:
        """The effective flag: an unspelled `reinitialize` means ``False``."""
        return bool(self.reinitialize)


# ========================================
# 4. Data Loading and Operations
# ========================================


class DataSourceKind(Enum):
    """Structural kind of an external data source."""

    GRID = "grid"
    POINTS = "points"
    STATIC = "static"


@dataclass
class DataSourceDeterminism:
    """Reproducibility contract a source advertises to bindings (esm-spec §8.9.2)."""

    endian: str | None = None  # "little" | "big"
    float_format: str | None = None  # "ieee754_single" | "ieee754_double"
    integer_width: int | None = None  # 32 | 64


@dataclass
class DataSourceLocation:
    """File discovery configuration for a data source."""

    url_template: str
    mirrors: list[str] = field(default_factory=list)


@dataclass
class DataSourceTemporal:
    """Temporal coverage and record layout for a data source.

    Its PRESENCE is what makes a source's outputs time-varying, and that is what
    seeds a consuming parameter DISCRETE rather than CONST (CONFORMANCE_SPEC
    §5.7.2). Absence means non-time-varying: read once, folded at bind.
    """

    start: str | None = None
    end: str | None = None
    file_period: str | None = None
    frequency: str | None = None
    records_per_file: int | str | None = None
    time_variable: str | None = None
    # DEPRECATED source-wide default of each consuming parameter's
    # ``from.records_per_sample`` (esm-spec §8.3, §8.5.1; removed at esm 3.0.0).
    records_per_sample: int | None = None


@dataclass
class DataSource:
    """
    A named external data source reduced to pure I/O: it locates, reads,
    decodes, slices and filters bytes on disk (esm-spec §8).

    It exposes NO variables and is NOT a component — it cannot be a
    coupling endpoint, a subsystem, or a scoped-name path root. A model consumes
    it by declaring a PARAMETER whose ``update`` names this source and binds one
    of its ``file_variable``s (:class:`DataSourceBinding`); the parameter owns
    the units. Grid geometry a source reads arrives as ordinary parameters and
    is transformed downstream by ``faq`` FAQs and coupling expressions.
    """

    name: str
    kind: DataSourceKind
    source: DataSourceLocation
    temporal: DataSourceTemporal | None = None
    determinism: DataSourceDeterminism | None = None
    reference: Reference | None = None
    metadata: dict[str, Any] = field(default_factory=dict)
    # Format-specific DECODE options passed to the reader verbatim, the
    # source-level default `select` / `record_filter` / `extent` descriptors.
    # Carried as authored JSON so a document round-trips without losing them;
    # the ESIO provider path reads them off the raw document.
    reader_options: dict[str, Any] | None = None
    select: dict[str, Any] | None = None
    record_filter: dict[str, Any] | None = None
    extent: dict[str, Any] | None = None


@dataclass
class Operator:
    """A registered runtime operator (e.g., dry deposition, wet scavenging)."""

    operator_id: str
    needed_vars: list[str]
    # The operators-map key this entry was declared under (like Model /
    # ReactionSystem / DataSource carry). Set at parse time; the serializer
    # re-emits the operator under it.
    name: str = ""
    modifies: list[str] | None = None
    reference: Reference | None = None
    config: dict[str, Any] = field(default_factory=dict)
    description: str | None = None


@dataclass
class RegisteredFunctionSignature:
    """Calling convention for a RegisteredFunction (see esm-spec §9.2)."""

    arg_count: int
    arg_types: list[str] | None = None
    return_type: str | None = None


@dataclass
class RegisteredFunction:
    """A named pure function invoked inside expressions via the 'call' op."""

    id: str
    signature: RegisteredFunctionSignature
    units: str | None = None
    arg_units: list[str | None] | None = None
    description: str | None = None
    references: list[Reference] = field(default_factory=list)
    config: dict[str, Any] = field(default_factory=dict)


class CouplingType(Enum):
    """Types of coupling between model components matching ESM schema."""

    OPERATOR_COMPOSE = "operator_compose"
    COUPLE = "couple"
    VARIABLE_MAP = "variable_map"
    OPERATOR_APPLY = "operator_apply"
    CALLBACK = "callback"
    EVENT = "event"
    # A `coupling_import` entry references a coupling-library file and binds its
    # declared roles to assembly components (esm-spec §10.10). It carries no
    # wiring of its own; at flatten it expands into concrete edges.
    COUPLING_IMPORT = "coupling_import"


@dataclass
class ConnectorEquation:
    """Single equation in a connector system."""

    from_var: str
    to_var: str
    transform: str
    expression: Expr | None = None


@dataclass
class Connector:
    """Connector system with equations."""

    equations: list[ConnectorEquation] = field(default_factory=list)


# Base class for all coupling entries
@dataclass
class BaseCouplingEntry:
    """Base class for all coupling entry types."""

    coupling_type: CouplingType
    description: str | None = None


@dataclass
class OperatorComposeCoupling(BaseCouplingEntry):
    """Coupling entry for operator_compose type."""

    coupling_type: CouplingType = field(default=CouplingType.OPERATOR_COMPOSE, init=False)
    systems: list[str] = field(default_factory=list)
    translate: dict[str, Any] = field(default_factory=dict)
    # Spatial-lift strategy (esm-spec §10.5). ``"pointwise"`` requests the
    # flattener array-ify each merged reaction+operator state ODE onto the grid
    # (per-cell reaction evaluation). None ⇒ no lift (0-D / already-array system).
    lifting: str | None = None
    # esm-libraries-spec §4.7.1 step 5, TRI-STATE — ``None`` is not ``False``:
    #
    #   None   the author has not said. A zero-merge is then
    #          ``operator_compose_no_merge``, an ERROR (such an entry is
    #          indistinguishable from one that is absent); a partial merge is a
    #          warning.
    #   True   the ``systems[1]`` equations are CONTRIBUTIONS and every one must
    #          land; any shortfall, partial included, is a hard refusal.
    #   False  a standalone-contributing operator, DECLARED. Unmatched equations
    #          are expected and nothing is reported.
    require_match: bool | None = None


@dataclass
class CouplingCouple(BaseCouplingEntry):
    """Coupling entry for couple type."""

    coupling_type: CouplingType = field(default=CouplingType.COUPLE, init=False)
    systems: list[str] = field(default_factory=list)
    connector: Connector | None = None
    # Spatial-lift strategy (esm-spec §10.5); see OperatorComposeCoupling.
    lifting: str | None = None


@dataclass
class VariableMapCoupling(BaseCouplingEntry):
    """Coupling entry for variable_map type."""

    coupling_type: CouplingType = field(default=CouplingType.VARIABLE_MAP, init=False)
    from_var: str | None = None
    to_var: str | None = None
    # EITHER one of the legacy enum strings ("param_to_var", "identity",
    # "additive", "multiplicative", "conversion_factor") OR an ExpressionNode
    # (in-progress-0.8.0 widening; operator-node object only on the wire).
    # An expression transform must reference the entry's `from` variable and
    # takes no `factor`; every variable reference inside it is already a
    # fully-scoped reference into the flattened coupled system.
    transform: str | Expr | None = None
    factor: float | None = None
    # Spatial-lift strategy (esm-spec §10.5); see OperatorComposeCoupling. The
    # schema declares `lifting` on variable_map, couple AND operator_compose —
    # `wildfire_atmosphere_ocean.esm` maps 0-D <-> spatial with it on six
    # variable_map edges, all of which were dropped on emit.
    lifting: str | None = None


@dataclass
class OperatorApplyCoupling(BaseCouplingEntry):
    """Coupling entry for operator_apply type."""

    coupling_type: CouplingType = field(default=CouplingType.OPERATOR_APPLY, init=False)
    operator: str | None = None


@dataclass
class CallbackCoupling(BaseCouplingEntry):
    """Coupling entry for callback type."""

    coupling_type: CouplingType = field(default=CouplingType.CALLBACK, init=False)
    callback_id: str | None = None
    config: dict[str, Any] = field(default_factory=dict)


@dataclass
class EventCoupling(BaseCouplingEntry):
    """Coupling entry for event type."""

    coupling_type: CouplingType = field(default=CouplingType.EVENT, init=False)
    event_type: str | None = None
    name: str | None = None
    conditions: list[Expr] = field(default_factory=list)
    trigger: DiscreteEventTrigger | None = None
    affects: list[AffectEquation] = field(default_factory=list)
    affect_neg: list[AffectEquation] = field(default_factory=list)
    root_find: str | None = None
    reinitialize: bool | None = None


@dataclass
class CouplingImport(BaseCouplingEntry):
    """Coupling entry that imports a coupling-library file (esm-spec §10.10).

    ``ref`` is a §4.7 reference to a coupling-library file (a document with a
    top-level ``coupling_roles`` map); ``bind`` maps every declared role name to
    an assembly component (a top-level models/reaction_systems key
    or a dotted ``Parent.Child`` subsystem path). The entry declares no wiring of
    its own — at flatten (:mod:`earthsci_ast.coupling_imports`) it expands into
    concrete edges spliced in its position, while the source entry is preserved
    for round-trip.
    """

    coupling_type: CouplingType = field(default=CouplingType.COUPLING_IMPORT, init=False)
    ref: str | None = None
    bind: dict[str, str] = field(default_factory=dict)


#: One entry of a document's ``coupling`` list (esm-spec §10): any of the
#: coupling dataclasses, told apart by their ``coupling_type`` field
#: (:class:`CouplingType`), which is the wire ``type`` discriminator.
CouplingEntry = Union[
    OperatorComposeCoupling,
    CouplingCouple,
    VariableMapCoupling,
    OperatorApplyCoupling,
    CallbackCoupling,
    EventCoupling,
    CouplingImport,
]


# ========================================
# 5. Computational Domain and Solving
# ========================================


@dataclass
class TemporalDomain:
    """Temporal domain specification."""

    start: str | None = None  # ISO datetime string
    end: str | None = None  # ISO datetime string
    reference_time: str | None = None  # ISO datetime string


# Initial conditions are no longer a domain-level concept. As of v0.8.0 a
# component's initial fields are declared with `ic` op equations in the model
# (LHS ``{op: "ic", args: [<var>]}``, RHS = the initial field; esm-spec §11.4).
# The former ``InitialConditionType`` enum and ``InitialCondition`` dataclass,
# along with ``Domain.initial_conditions``, have been removed.


# Boundary conditions are not a declared concept in the format: there is no
# `bc` op and no `boundary_conditions` field. BCs are baked into the
# discretization rewrite rules' `makearray` bodies (esm-spec §9.6.8). The former
# ``BoundaryCondition`` / ``BoundaryConditionKind`` / ``BCContributedBy`` types
# and the ``Model.boundary_conditions`` field have been removed.


@dataclass
class Domain:
    """Comprehensive computational domain specification.

    A domain carries no boundary-condition data: BCs are not a declared concept
    in the format (they are baked into discretization rewrite rules, §9.6.8).
    """

    name: str | None = None
    independent_variable: str | None = None
    temporal: TemporalDomain | None = None

    # esm-schema.json $defs/Domain. `element_type` selects the floating point
    # precision of the assembled problem and `array_type` its array backend
    # (e.g. "CuArray"). Both were absent here until 2026-08-24, so `load` DROPPED
    # them and a document asking for Float32 or a GPU backend silently got the
    # defaults -- and `to_json` round-tripped the loss back out.
    element_type: str | None = None
    array_type: str | None = None

    # Legacy support for backwards compatibility
    dimensions: dict[str, Any] | None = None
    coordinates: dict[str, list[float]] = field(default_factory=dict)
    boundaries: dict[str, Any] = field(default_factory=dict)


# ========================================
# 6. Metadata and File Structure
# ========================================


@dataclass
class Reference:
    """Bibliographic reference."""

    title: str
    authors: list[str] = field(default_factory=list)
    journal: str | None = None
    year: int | None = None
    doi: str | None = None
    url: str | None = None
    # Free-form annotation (schema `Reference.notes`). It is the ONLY field a
    # `reference` block carrying no citation/doi/url can hold, so dropping it
    # emptied such a block entirely.
    notes: str | None = None


@dataclass
class Metadata:
    """Metadata about the model or dataset."""

    title: str
    description: str | None = None
    authors: list[str] = field(default_factory=list)
    created: str | None = None  # ISO datetime string
    modified: str | None = None  # ISO datetime string
    version: str = "1.0"
    references: list[Reference] = field(default_factory=list)
    keywords: list[str] = field(default_factory=list)
    custom: dict[str, Any] = field(default_factory=dict)
    # Schema `metadata.license`: an SPDX-style licence string.
    license: str | None = None
    # Diagnostics stamped by discretize() (esm-spec RFC §12). Core tooling only
    # carries them; it neither derives nor validates them here.
    system_class: str | None = None  # "ode" | "dae"
    dae_info: dict[str, Any] | None = None
    discretized_from: dict[str, Any] | None = None
    # Reserved downstream-catalog extension point. The schema's description is
    # normative: "core tooling MUST NOT assign meaning to them and MUST preserve
    # them across parse -> emit like any other metadata field." Carried verbatim.
    x_esd: dict[str, Any] | None = None

    @property
    def name(self) -> str:
        """Alias for title field (matches JSON 'name' key)."""
        return self.title


@dataclass
class EsmFile:
    """Root container for an ESM format file."""

    version: str
    metadata: Metadata
    models: dict[str, Model] = field(default_factory=dict)
    reaction_systems: dict[str, ReactionSystem] = field(default_factory=dict)
    events: list[ContinuousEvent | DiscreteEvent] = field(default_factory=list)
    # Document-scoped ingest registry (esm-spec §8). NOT components: a source
    # is consumed by a parameter whose `update` names it, never by a coupling
    # edge or a subsystem mount.
    data_sources: dict[str, DataSource] = field(default_factory=dict)
    # The pre-0.3.0 runtime-operator registry. No document carries it (a
    # top-level `operators` block is the definition payload, held in
    # ``expression_templates``), so a load leaves it empty and the serializer
    # never writes it.
    operators: list[Operator] = field(default_factory=list)
    registered_functions: dict[str, RegisteredFunction] = field(default_factory=dict)
    coupling: list[CouplingEntry] = field(default_factory=list)
    # File-local enum mappings for the `enum` AST op (esm-spec §9.3). Keyed by
    # enum name; each value maps symbolic names to integers (any integer, so
    # a source table's zero- or negative-valued code can be named). Resolved
    # at load time by `lower_enums` before expression evaluation.
    enums: dict[str, dict[str, int]] = field(default_factory=dict)
    # A single shared spatiotemporal domain (v0.8.0). Spatiality of individual
    # variables is expressed via their ``shape``; there is one domain per file,
    # not a map of named domains.
    domain: Domain | None = None
    # Document-scoped registry of named index sets (RFC semiring-faq-unified-ir
    # §5.2), keyed by name — the single, document-level declaration site for
    # every iteration domain shared by all models in the file. Each entry is an
    # IndexSet dict: interval / categorical / derived / ragged. Referenced from
    # aggregate range specs of the form {"from": <name>} and from variable
    # ``shape`` lists. Moved here from ``Model`` in v0.8.0.
    index_sets: dict[str, Any] = field(default_factory=dict)
    # Document-scoped, OPTIONAL registry of coordinate variables (RFC
    # streaming-output-sinks §8), keyed by name — a peer of `index_sets`. Each
    # entry marks an existing data array (`source`) or an inline `values` vector
    # as a physical coordinate and attaches CF metadata. Carried verbatim: the
    # core spec attaches no behaviour to it beyond preservation.
    coordinates: dict[str, Any] = field(default_factory=dict)
    # Document-scoped, OPTIONAL solver hints (esm-spec §2.2) — stiffness,
    # integration tolerances and a splitting hint the document knows about
    # itself. Purely additive and purely ADVISORY: presence changes no
    # equations, no classification and no flattened system. ``None`` when the
    # document declares none; absence is NOT a synonym for any default value.
    solver: Solver | None = None
    # Top-level DECLARATIONS (esm-spec §9.7.1), peers of `index_sets`.
    # They survive `parse -> emit` verbatim, which
    # is what makes a pure TEMPLATE-LIBRARY file — one carrying only these — a
    # representable document kind: dropping them emitted `{esm, metadata,
    # index_sets}`, which carries none of the five top-level payload keys and so
    # fails the schema's top-level `anyOf`. The file was legal on disk and
    # illegal the moment it was loaded and re-emitted.
    expression_templates: dict[str, Any] = field(default_factory=dict)
    # Whether the document declared a top-level `operators` block at all. An
    # operator-library file's `operators` MAY be empty (esm 2.4.0: a library
    # that only documents operator names, such as lib/vector_calculus.esm), so
    # the block's presence, not its size, is what marks the library kind.
    operators_declared: bool = False
    # Top-level DECLARATION of a coupling-library file's formal role parameters
    # (esm-spec §10.9), and the SOLE positive identifier of that file kind. Held
    # verbatim for the same reason `expression_templates` is: a library carries
    # no component, so dropping the block emits a document with none of the
    # top-level payload keys, which the schema's root `anyOf` rejects — the file
    # is legal on disk and illegal the moment it is loaded and re-emitted.
    coupling_roles: dict[str, Any] = field(default_factory=dict)
    metaparameters: dict[str, Any] = field(default_factory=dict)
    # The PER-COMPONENT expression-template registries as they stood after the
    # Option-B load (esm-spec §9.6.4 rule 5) and BEFORE `expand_document` folded
    # every reference into its call site. Keyed ``"models.<name>"`` /
    # ``"reaction_systems.<name>"`` — the same key shape Julia's
    # ``EsmFile.component_templates`` uses — each value the component's raw
    # ``expression_templates`` block.
    #
    # A save writes each as its component's ``operators``, with the references
    # its unedited expansions came from (``saved_calls.py``), and `flatten`
    # merges them into the registry esm-libraries-spec §4.7.5 step 4 makes a
    # field of the flattened representation.
    component_templates: dict[str, Any] = field(default_factory=dict)
    # As ``ExprNode.template_literals``, for the literals outside any operator
    # node or equation, by JSON pointer without the leading ``/``.
    template_literals: dict[str, dict[str, Any]] = field(
        default_factory=dict, repr=False, compare=False
    )
    # The directory a relative ``coupling_import`` ``ref`` resolves against
    # (esm-spec §10.10 -> §4.7: "relative to the directory of the referencing
    # file"). ``coupling_import`` expands at ``flatten``, which never learns where
    # the document came from, so the loader records the base here and
    # ``expand_coupling_imports`` prefers it over its own ``base_path``. Recorded
    # only from a base the caller really gave (``load_path`` always has one);
    # ``None`` for a document built in memory, whose base is the caller's.
    # Loader-only, like ``component_templates``: never serialized, and excluded
    # from comparison so two loads of the same document from different
    # directories stay equal.
    coupling_import_base: str | None = field(default=None, repr=False, compare=False)
    # The directory *D* a relative ``solver.external`` resolves against
    # (esm-spec §2.2.6): the directory of the file read, else the explicit
    # base, else the working directory at load. Absolute and dot-segment free.
    # ``None`` for a document built in memory, whose *D* is the working
    # directory when the location is asked for. Loader-only and non-compared,
    # like ``coupling_import_base``.
    document_base: str | None = field(default=None, repr=False, compare=False)
    # Top-level lift edges already replaced by concrete components during
    # reference resolution. The subsystem resolver still needs their names.
    _lifted_mount_names: frozenset[str] = field(
        default=frozenset(), init=False, repr=False, compare=False
    )

    @property
    def esm(self) -> str:
        """Alias for version field (matches JSON 'esm' key)."""
        return self.version
