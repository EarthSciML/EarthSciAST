"""Expressions of a document compiled on their own, with the right-hand side's
parameters and forcing."""

from __future__ import annotations

from collections.abc import Collection, Iterator, Mapping, Sequence
from typing import TYPE_CHECKING, Any

import numpy as np

from ..array_program import ArrayProgram
from ..array_program.kernels import (
    KernelExpression,
    KernelInputs,
    lower_derivative_kernel,
    lower_kernel,
)
from ..array_program.names import as_element_type, blocks_of, classify_names, element_type_of
from ..array_program.nodes import ForcingSlot, ParameterSlot, StateBlock, vector_type
from ..array_program.selection import split_states
from ..array_program.verify import verify
from ..compiler import CompilerRefusedRuleError, use_policy
from ..error_handling import AFFECT_READS_POST_VALUE, KEY_PRECISION_INSUFFICIENT
from ..esm_types import Expr, ExprNode
from ..expr_walk import iter_free_names, map_children
from ..parse import _parse_expression
from ..power_lowering import lower_powers
from ..precision import (
    PrecisionError,
    PrecisionRules,
    binary32_keys_of,
    check_subscripts,
    read_by_derived_sets,
    refuse_inexact_key,
)
from ..simplification import simplify_expressions
from ..simulation_array import _resolve_index_set_shape
from ..strip import StrippedConstructs, _declared_sets, _expr_sets, stripped
from .forcing import ForcingSet
from .kernels import KernelSpec, KernelSpecError, read_specs
from .programs import (
    Program,
    ProgramSource,
    RhsProgram,
    _build_of,
    _length,
    _vector,
    rhs_program,
)
from .runtime import require_jax

if TYPE_CHECKING:
    from ..prepared_system import PreparedSystem


class Kernel(Program):
    """One kernel of a set.

    The fragment is ``f(u, z, p, t, dt, forcing)`` and returns its outputs in one
    vector, in the order of its spec and each column-major. ``z`` holds the
    unknowns that ``strip`` removed.
    """

    def __init__(self, program: ArrayProgram, source: ProgramSource, labels: Sequence[str]) -> None:
        super().__init__(program, source)
        #: What each output is called, in order.
        self.labels = tuple(labels)

    @property
    def z_layout(self) -> tuple[StateBlock, ...]:
        """The blocks of ``z``."""
        return self.program.inputs.unknowns

    def __call__(  # type: ignore[override]
        self, u: Any, z: Any, p: Any, t: Any, dt: Any, forcing: ForcingSet
    ) -> np.ndarray:
        """The outputs at these arguments as a NumPy vector. Compiles on the first
        call only, and raises the first check that fails, with its code."""
        require_jax()
        value = self.source.compiled.run(
            self.program,
            _vector("u", u, self.n_states, self.state_type),
            _vector("z", z, _length(self.z_layout), vector_type(self.z_layout)),
            self.checked_arguments(p, forcing),
            np.asarray(t, dtype=np.float64),
            np.asarray(dt, dtype=np.float64),
            forcing.buffers,
        )
        return np.asarray(value)


class KernelSet(Mapping[str, Kernel]):
    """The kernels of one call, by name. They take the same ``u``, ``z``, ``p`` and
    forcing set: those of ``rhs``, the right-hand side without what ``strip``
    removed, and the unknowns of ``z_layout``."""

    def __init__(
        self, kernels: Mapping[str, Kernel], rhs: RhsProgram, z_layout: tuple[StateBlock, ...]
    ) -> None:
        self._kernels = dict(kernels)
        #: Its ``aux`` holds the unknowns of ``z_layout`` that it reads.
        self.rhs = rhs
        self.z_layout = z_layout

    @property
    def n_states(self) -> int:
        return self.rhs.n_states

    @property
    def state_layout(self) -> tuple[StateBlock, ...]:
        return self.rhs.state_layout

    @property
    def parameters(self) -> tuple[ParameterSlot, ...]:
        return self.rhs.parameters

    @property
    def forcing_slots(self) -> tuple[ForcingSlot, ...]:
        return self.rhs.forcing_slots

    @property
    def source(self) -> ProgramSource:
        return self.rhs.source

    def __getitem__(self, name: str) -> Kernel:
        return self._kernels[name]

    def __iter__(self) -> Iterator[str]:
        return iter(self._kernels)

    def __len__(self) -> int:
        return len(self._kernels)


def compile_kernels(prob: Any, specs: Any) -> KernelSet:
    """The kernels ``specs`` describe, for the document of ``prob`` and what
    ``strip`` removed from it.

    An output that names nothing is ``kernel_output_unresolved``, and an affect
    that reads a variable its own event assigns is ``affect_reads_post_value``.
    """
    read = read_specs(specs)
    whole = rhs_program(prob)
    source, constructs = whole.source, stripped(prob)
    prepared, constants = source.prepared, source.compiled.constants
    z = [name for name in prepared.state_names if name in constructs.unknowns]
    rhs = whole
    if z:
        kept = [name for name in prepared.state_names if name not in z]
        rhs = RhsProgram(split_states(whole.program, prepared, kept), source)
        verify(rhs.program)
    passes = {record.name for record in prob.compiler_report.passes if record.ran}
    # A program is prepared from the arrays of the build, which are rounded.
    inexact = {**prepared.inexact_inputs, **_build_of(prob)._prepared.inexact_inputs}
    kernels = {}
    for spec in read:
        step_sizes = _step_sizes(spec, prepared)
        inputs = KernelInputs(frozenset(z), step_sizes)
        # What the lowering evaluates is set-up and not a rule that is compiled.
        with use_policy(None):
            if spec.name == "rhs":
                labels = [block.name for block in rhs.state_layout]
                program = lower_derivative_kernel(prepared, inputs, constants)
            else:
                outputs = _Outputs(spec, prepared, constructs, rhs.state_layout, passes)
                labels, expressions = outputs.resolve()
                declared = {"float32": "Float32", "float64": "Float64"}
                check_subscripts(
                    prepared.flat, [(e.value, declared[e.element_type]) for e in expressions]
                )
                _check_keys(spec, [e.value for e in expressions], whole, inexact)
                program = lower_kernel(prepared, expressions, inputs, constants)
        kernels[spec.name] = Kernel(program, source, labels)
    return KernelSet(kernels, rhs, blocks_of(prepared, z, "public"))


def _check_keys(
    spec: KernelSpec, expressions: Sequence[Expr], rhs: RhsProgram, inexact: Mapping[str, float]
) -> None:
    """Refuse a binary32 key of the kernel whose values binary32 cannot hold. The
    document's own keys were checked when the Problem was built."""
    prepared = rhs.source.prepared
    slots = {slot.name for slot in rhs.forcing_slots}
    keys = binary32_keys_of(expressions, prepared.element_types)
    for name in sorted(keys - prepared.narrow_keys):
        if name in slots:
            raise PrecisionError(
                KEY_PRECISION_INSUFFICIENT,
                f"kernel '{spec.name}' uses the binary32 input '{name}' as a key and the document "
                "does not, so the data of a forcing set would be rounded without a check; declare "
                'it "Float64" (esm-spec §11.3.3)',
            )
        if name in inexact:
            refuse_inexact_key(name, inexact[name])


def _step_sizes(spec: KernelSpec, prepared: PreparedSystem) -> frozenset[str]:
    """The parameters of ``spec`` that read the step size."""
    names = classify_names(prepared)
    for name in spec.dt_params:
        variable = prepared.flat.parameters.get(name)
        entry = names.resolve(name)
        if variable is None or variable.shape or entry is None:
            raise KernelSpecError(
                f"kernel '{spec.name}': the `dt_params` entry '{name}' is not a scalar parameter"
            )
        if entry.kind not in ("parameter", "forcing"):
            raise KernelSpecError(
                f"kernel '{spec.name}': the `dt_params` entry '{name}' has a value that data "
                "gave when the Problem was built"
            )
        if name in read_by_derived_sets(prepared.flat)[0]:
            raise CompilerRefusedRuleError(
                "jax",
                f"kernel {spec.name}",
                f"a derived index set depends on '{name}', which reads the step size",
            )
    return frozenset(spec.dt_params)


class _Outputs:
    """Finds what the outputs of one spec stand for."""

    def __init__(
        self,
        spec: KernelSpec,
        prepared: PreparedSystem,
        constructs: StrippedConstructs,
        state: tuple[StateBlock, ...],
        passes: Collection[str],
    ) -> None:
        self._spec = spec
        self._prepared = prepared
        self._flat = prepared.flat
        domain = prepared.flat.domain
        #: The precision of a value that nothing gives one.
        self._element_type = as_element_type(None if domain is None else domain.element_type)
        self._precisions = PrecisionRules(prepared.element_types)
        self._constructs = constructs
        self._state = state
        self._passes = passes
        self._assigned: dict[str, KernelExpression] = {}

    def resolve(self) -> tuple[list[str], list[KernelExpression]]:
        """The label and the expression of each output, or of each state for a map."""
        outputs = self._spec.outputs
        maps = [output for output in outputs if "affect" in output or "assign" in output]
        if maps and len(maps) != len(outputs):
            raise self._error(
                "has outputs that assign (`assign`, `affect`) and outputs that are values; the "
                "output of a map is the whole state"
            )
        if maps:
            for output in outputs:
                self._assign(output)
            return [block.name for block in self._state], [
                self._assigned.get(block.name)
                or KernelExpression(block.name, self._rule(block.name), block.name)
                for block in self._state
            ]
        found = [self._value(position, output) for position, output in enumerate(outputs, 1)]
        labels = [output.get("label", label) for output, (label, _) in zip(outputs, found)]
        return labels, [expression for _, expression in found]

    # -- errors --------------------------------------------------------------------- #

    def _error(self, problem: str) -> KernelSpecError:
        return KernelSpecError(f"kernel '{self._spec.name}' {problem}")

    def _unresolved(self, what: str) -> KernelSpecError:
        return self._error(f"names {what}, which does not resolve")

    def _rule(self, label: str) -> str:
        return f"kernel {self._spec.name}: {label}"

    # -- values ---------------------------------------------------------------------- #

    def _value(self, position: int, output: Mapping[str, Any]) -> tuple[str, KernelExpression]:
        """The default label of an output that is a value, and its expression."""
        shape = None
        if "observed" in output:
            label = written = output["observed"]
            axes = _declared_sets(label, self._flat)
            if axes is None:
                raise self._unresolved(f"the observed '{label}'")
        elif "expr" in output:
            label, written = f"out[{position}]", output["expr"]
            axes = self._axes(written, label)
        elif "residual" in output:
            label = output["residual"]
            written = self._named(self._constructs.residuals, "id", label, "residual")["expr"]
            axes = self._axes(written, label)
        elif "condition" in output:
            label = f"{output['condition']}.condition[{output.get('index', 1)}]"
            written = self._condition(output["condition"], output.get("index", 1))
            axes = self._axes(written, label)
        else:
            label = output["update"]
            written = self._update(label, output.get("index"))
            axes = _declared_sets(label, self._flat) or []
            shape = _resolve_index_set_shape(axes, self._flat.index_sets) if axes else ()
        value = self._expression(written, label)
        rule = self._rule(output.get("label", label))
        element_type = self._element_type
        if "update" in output:
            element_type = element_type_of(self._prepared, label)
            self._precisions.check_equation(label, value)
        name = f"out[{position}]"
        return label, KernelExpression(name, rule, value, tuple(axes), shape, element_type)

    def _named(self, held: list[dict[str, Any]], key: str, name: str, what: str) -> dict[str, Any]:
        for entry in held:
            if entry[key] == name:
                return entry
        raise self._unresolved(f"the {what} '{name}'")

    def _condition(self, event: str, index: int) -> Any:
        held = self._named(self._constructs.events, "id", event, "event")
        if held["kind"] == "continuous":
            conditions = held.get("conditions") or []
        else:
            trigger = held.get("trigger") or {}
            conditions = []
            if trigger.get("type") == "condition":
                conditions = [{"op": "ifelse", "args": [trigger["expression"], 1.0, 0.0]}]
        if index > len(conditions):
            raise self._unresolved(f"condition {index} of the event '{event}'")
        return conditions[index - 1]

    def _update(self, parameter: str, index: int | None) -> Any:
        held = self._constructs.parameter_updates
        rules = self._named(held, "parameter", parameter, "update of the parameter")["rules"]
        if index is None and len(rules) != 1:
            raise self._error(
                f"names the update of the parameter '{parameter}', which has {len(rules)} rules, "
                "without an `index`"
            )
        if (index or 1) > len(rules):
            raise self._unresolved(f"rule {index} of the update of the parameter '{parameter}'")
        return rules[(index or 1) - 1]["expression"]

    # -- maps ------------------------------------------------------------------------ #

    def _assign(self, output: Mapping[str, Any]) -> None:
        """Note what a map output assigns. A later one overwrites an earlier one."""
        if "assign" in output:
            target = output["assign"]
            block = self._target(target, f"the target '{target}'")
            axes = _declared_sets(target, self._flat) or []
            found = self._axes(output["from"], target)
            if found and found != axes:
                raise self._error(
                    f"assigns '{target}', over [{', '.join(axes)}], a value over "
                    f"[{', '.join(found)}]"
                )
            self._set(block, output["from"])
            return
        name = output["affect"]
        event = self._named(self._constructs.events, "id", name, "event")
        affects = event.get("affect_neg" if output.get("negative") is True else "affects")
        if affects is None:
            raise self._unresolved(f"the negative affects of the event '{name}'")
        assigned = {affect["lhs"] for affect in affects}
        for affect in affects:
            target = affect["lhs"]
            for read in sorted(assigned & _bare_reads(self._expression(affect["rhs"], target))):
                raise KernelSpecError(
                    f"kernel '{self._spec.name}': the event '{name}' assigns '{read}', and its "
                    f"affect on '{target}' reads '{read}' bare, which is the value after the "
                    f"event; write Pre({read}) for the value before it",
                    AFFECT_READS_POST_VALUE,
                )
            self._set(
                self._target(target, f"the affect target '{target}' of '{name}'"), affect["rhs"]
            )

    def _target(self, name: str, what: str) -> StateBlock:
        for block in self._state:
            if block.name == name:
                return block
        raise self._unresolved(f"{what} (not an unknown of `u`)")

    def _set(self, block: StateBlock, written: Any) -> None:
        name = block.name
        axes = tuple(_declared_sets(name, self._flat) or ())
        value = self._expression(written, name)
        self._precisions.check_equation(name, value)
        self._assigned[name] = KernelExpression(
            name, self._rule(name), value, axes, block.shape, block.element_type
        )

    # -- expressions ----------------------------------------------------------------- #

    def _axes(self, written: Any, label: str) -> list[str]:
        """The index sets of a value, in order."""
        try:
            return _expr_sets(written, self._flat)
        except ValueError as error:
            raise self._error(f"has the output '{label}' of no certain shape: {error}") from error

    def _expression(self, written: Any, label: str) -> Expr:
        """``written``, which is JSON, as the build has its own expressions."""
        if "power_lowering" in self._passes:
            written, _ = lower_powers(written)
        if "simplification" in self._passes:
            written, _ = simplify_expressions(written)
        try:
            expression = _parse_expression(written)
        except (KeyError, TypeError, ValueError) as error:
            raise self._error(f"has the output '{label}' that is no expression: {error}") from error
        for name in iter_free_names(expression):
            if name != "t" and name not in self._flat.index_sets:
                if _declared_sets(name, self._flat) is None:
                    raise self._unresolved(f"'{name}' in the output '{label}'")
        return expression


def _bare_reads(expression: Expr) -> set[str]:
    """The names that ``expression`` reads outside ``Pre``."""

    def without_pre(e: Expr) -> Expr:
        if not isinstance(e, ExprNode):
            return e
        return 0.0 if e.op == "Pre" else map_children(e, without_pre)

    return set(iter_free_names(without_pre(expression)))
