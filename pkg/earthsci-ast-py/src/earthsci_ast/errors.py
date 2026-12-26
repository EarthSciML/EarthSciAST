"""Base exception for all earthsci_ast errors."""

from __future__ import annotations


class EarthSciAstError(Exception):
    """Root of the earthsci_ast exception hierarchy.

    Every exception raised by this package derives from this class, so callers
    can catch all package errors with a single ``except EarthSciAstError``.
    """


class ParseError(EarthSciAstError, ValueError):
    """Raised when JSON data cannot be parsed into ESM objects.

    Raised by :func:`load_path` / :func:`load_string` / :func:`load_document`
    when the input is structurally invalid (e.g. an operator missing a required
    field). Subclasses ``ValueError`` as well as ``EarthSciAstError``, so
    ``except ValueError`` catches it.
    """


class UnknownParameterError(EarthSciAstError, ValueError):
    """Raised when a ``parameter_overrides`` key names no parameter of the model
    (esm-spec §6.6.2 "Unrecognized override keys").

    Silently ignoring such a key is a *wrong answer*, not a missing one: the
    author writes an override, nothing happens, and the run quietly measures
    the configuration they thought they had switched off — the same failure
    shape that made a mis-keyed override invisible before the §6.6.2 name
    resolution existed. Rust raises ``SimulateError::InvalidParameter`` here and
    Julia an ``ArgumentError``; this is the Python surface of the same contract.

    Subclasses ``ValueError`` as well as ``EarthSciAstError`` because it is an
    invalid *argument*, so callers that ``except ValueError`` around a
    ``simulate`` call still catch it.
    """


class AmbiguousOutputNameError(EarthSciAstError, KeyError):
    """Raised when a name read from a result matches no variable exactly and its
    last dotted segment is shared by more than one variable (CONFORMANCE_SPEC
    §5.17.4) -- ``sol["O3"]`` when both ``Chem.O3`` and ``Sink.O3`` exist.

    A last-segment match is accepted only when it designates exactly one
    variable; choosing one of several, or returning all of them, would hand back
    a variable the caller did not name. Subclasses ``KeyError`` so ``name in
    sol`` and ``sol.get(name)`` keep their not-found behaviour.
    """

    def __init__(self, name: str, candidates: list[str]) -> None:
        from .error_handling import AMBIGUOUS_OUTPUT_NAME

        self.code = AMBIGUOUS_OUTPUT_NAME
        self.name = name
        self.candidates = list(candidates)
        super().__init__(
            f"{name!r} names no variable exactly, and its last segment is shared by "
            f"{', '.join(self.candidates)}; name one of them in full"
        )


class AmbiguousParameterError(UnknownParameterError):
    """Raised when a ``parameter_overrides`` key is a DOTTED SUFFIX of two or
    more of the flattened system's parameters (esm-spec §6.6.2 rule 4) — a
    shared local name (``gain`` for ``Left.gain`` and ``Right.gain``) or a
    shared partial qualification (``sub.g`` for ``Left.sub.g`` and
    ``Right.sub.g``).

    Distinct from :class:`UnknownParameterError`: the name exists, it just does
    not identify ONE parameter — the fix is to qualify it further with its
    owning component, not to correct the spelling. Subclasses it so a caller
    that only cares that the key did not resolve can catch the pair with one
    clause.
    """


class SimulationError(EarthSciAstError):
    """Exception raised during the SymPy bridge or simulation.

    Defined in this leaf module (it imports nothing from the package) rather
    than beside the code that raises it, because the modules that raise it sit
    on both sides of an import edge: ``expression`` and ``sympy_bridge`` raise
    it for a malformed expression or a cyclic algebraic system, and
    :mod:`earthsci_ast.compiler` — which :mod:`earthsci_ast.numpy_interpreter`
    imports, and which ``expression`` therefore imports transitively — raises
    its three ``compiler_*`` subclasses. ``expression.py`` re-exports the name,
    so ``earthsci_ast.simulation.SimulationError`` and every other established
    spelling are unchanged.
    """


class MissingDataError(SimulationError):
    """``E_TREEWALK_MISSING_DATA``: a SHAPED parameter reached construction with
    no value — no ``default``, no override, no caller array, and, for one the
    document feeds from a data source or a registered handler, no data from it
    either. esm-spec §10.10 makes "a parameter with neither a default nor a
    supplied value" an error when a problem is built.

    The message names the parameter, what the document says feeds it, and how a
    caller supplies it; ``reason`` adds why a data source's read failed, when one
    did. Julia and Rust raise the same code.
    """

    code = "E_TREEWALK_MISSING_DATA"

    def __init__(self, name: str, var: object, reason: str | None = None) -> None:
        self.name = name
        shape = getattr(var, "shape", None)
        shape_s = f" (shape [{', '.join(shape)}])" if shape else ""
        update = getattr(var, "update", None)
        rules = update if isinstance(update, list) else ([update] if update is not None else [])
        feeds = []
        for rule in rules:
            src = getattr(rule, "from_source", None)
            handler = getattr(rule, "handler", None)
            if src is not None:
                feeds.append(
                    f"the data source '{getattr(rule, 'source', None) or '?'}' "
                    f"(file_variable '{src.file_variable}')"
                )
            elif handler is not None:
                feeds.append(
                    f"the registered handler '{handler.handler_id}' (update kind "
                    f"'{rule.kind}'), which writes it only when it fires"
                )
        if not feeds:
            fed = "Nothing in the document gives it a value."
            how = (
                f"pass its array in `const_arrays={{'{name}': array}}`, or declare a `default` on it"
                if shape
                else f"pass it in `p={{'{name}': value}}`, or declare a `default` on it"
            )
        else:
            if reason is None:
                fed = (
                    f"The document feeds it from {' and '.join(feeds)}, and no data for it "
                    "was supplied at construction."
                )
            else:
                fed = (
                    f"The document feeds it from {' and '.join(feeds)}, which could not be "
                    f"read at construction: {reason}."
                )
            how = (
                "pass a provider for it in `providers` (or a `provider_factory`), or its "
                f"array in `const_arrays={{'{name}': array}}` (a constant snapshot), or "
                "declare a `default` on it"
            )
        kind = "shaped " if shape else ""
        if getattr(var, "default", None) is None:
            head = f"no data supplied for the {kind}parameter '{name}'{shape_s}, which declares no `default`."
            rule = (
                " A parameter with neither a default nor a supplied value is an error when a "
                "problem is built (esm-spec §10.10)."
            )
        else:
            # Only a failed read reaches here for a parameter with a default: the
            # data the caller asked construction to fetch is not there, and a
            # failed build raises (esm-libraries-spec §2.5.2) rather than
            # running on the placeholder.
            head = f"no data could be read for the {kind}parameter '{name}'{shape_s}."
            rule = ""
        super().__init__(f"{self.code}: {head} {fed}{rule} To supply it, {how}.")


class MissingInitialValueError(SimulationError):
    """``E_TREEWALK_MISSING_INITIAL_VALUE``: an unknown that needs a starting
    value reached construction with none — no ``default``, no initial condition
    or ``ic`` equation, and no caller ``u0`` (esm-spec §11.4). Julia and Rust
    raise the same code.
    """

    code = "E_TREEWALK_MISSING_INITIAL_VALUE"

    def __init__(self, names: list[str]) -> None:
        self.names = list(names)
        shown = ", ".join(f"'{n}'" for n in self.names[:5]) + (", …" if len(self.names) > 5 else "")
        first = self.names[0]
        super().__init__(
            f"{self.code}: no starting value for {len(self.names)} unknown(s) ({shown}): "
            "the unknown declares no `default`, and no initial condition, `ic` equation or "
            "caller `u0` sets it. An unknown with no starting value is an error when a problem "
            f"is built (esm-spec §11.4). To supply it, pass `u0={{'{first}': value}}` to "
            "`esm_problem`, or declare a `default` on the unknown."
        )


class IcReadsStateError(SimulationError):
    """``ic_reads_state``: an ``ic`` right-hand side reads a state, directly or
    through a chain of observeds (esm-spec §11.4.2). An ``ic`` is evaluated once
    at the run's start, before any state has a value, so the build refuses it at
    construction rather than evaluating it with a placeholder. Julia and Rust
    raise the same code.

    ``target`` is the ``ic`` target, ``state`` the state read, and ``chain`` the
    observeds the right-hand side reads on the way to it, in order (empty when
    it reads the state directly).
    """

    code = "ic_reads_state"

    def __init__(self, target: str, state: str, chain: list[str] | tuple[str, ...] = ()) -> None:
        self.target = target
        self.state = state
        self.chain = list(chain)
        path = "".join(f"'{n}', which reads " for n in self.chain)
        super().__init__(
            f"{self.code}: ic({target}) reads {path}'{state}', a state. An `ic` right-hand "
            "side is evaluated once, at the start of the run, before any state has a value, "
            "so it may read parameters, data, coordinates, `t` and observeds over those, "
            "but not a state (esm-spec §11.4.2). Seed it from a parameter or an observed "
            "that reads no state, or pass its value as `u0`."
        )


class InlineArrayShapeMismatchError(SimulationError):
    """``inline_array_shape_mismatch``: inline array data (a shaped variable's
    ``default``, a test's ``parameter_overrides`` / ``initial_conditions``
    value, or a caller's array for it) whose nesting disagrees with the declared
    shape: a wrong extent, a wrong rank or a ragged array (esm-spec §6.3,
    §6.6.2). ``validate()`` reports it when every axis has a load-time extent;
    the build refuses it with the same code otherwise, never truncating, padding
    or broadcasting the array. Julia and Rust raise the same code.
    """

    code = "inline_array_shape_mismatch"

    def __init__(self, name: str, detail: str) -> None:
        self.name = name
        super().__init__(f"{self.code}: '{name}': {detail}")


class AssertionCoordsInvalidError(EarthSciAstError):
    """``assertion_coords_invalid``: an inline-test assertion's ``coords`` do
    not resolve to one cell of its field (esm-spec §6.6.5 convention 1): a key
    that is not an index set of the field's shape, a position whose index
    ``ceil(c - 1/2)`` lies outside ``1..size``, or an unpinned axis of extent
    greater than 1. The runner refuses the assertion with this code when the
    axis's extent is known only at build; ``validate()`` reports the rest.
    """

    code = "assertion_coords_invalid"

    def __init__(self, detail: str) -> None:
        super().__init__(f"{self.code}: {detail}")


class DataSourceReaderUnresolvedError(EarthSciAstError, ValueError):
    """``data_source_reader_unresolved``: ``providers_from_document`` was to
    build providers for a data source that declares no ``metadata.esio_format``
    and whose ``url_template`` has no extension naming a reader (esm-spec
    §8.1.1): one the caller named in ``loaders`` or, when it named none, one a
    parameter reads. The source is refused rather than skipped,
    because a skipped source leaves its consumers on their ``default``, which
    a consumer cannot tell from data. Julia and Rust raise the same code.
    """

    code = "data_source_reader_unresolved"

    def __init__(self, source: str) -> None:
        self.source = source
        super().__init__(
            f"{self.code}: data_sources.{source} declares no metadata.esio_format "
            f"and its url_template has no extension that names a reader (.nc, .tif, "
            f".tiff, .csv), so no reader can be built for it. Declare its format, or name the "
            f"sources to build in `loaders` to leave this one unread "
            f"(esm-spec §8.1.1)"
        )


class RangeRestrictionError(SimulationError):
    """An operator selection, a tile or a lane set that cannot be made (API_SPEC
    §5.8, "Range-restricted right-hand sides").

    ``code`` is one of the ``range_*`` codes of
    :mod:`~earthsci_ast.error_handling`, and ``variable`` and ``index_set`` are
    those the message names, where it names one. ``missing`` is the first and the
    last cell that a tile reads and does not store.
    """

    def __init__(
        self,
        code: str,
        message: str,
        *,
        variable: str | None = None,
        index_set: str | None = None,
        missing: tuple[int, int] | None = None,
    ) -> None:
        self.code = code
        self.variable = variable
        self.index_set = index_set
        self.missing = missing
        super().__init__(f"{code}: {message}")
