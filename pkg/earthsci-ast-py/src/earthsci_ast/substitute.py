"""
Expression substitution and variable replacement functions.
"""

from __future__ import annotations

from dataclasses import replace

from .esm_types import (
    Equation,
    Expr,
    ExprNode,
)
from .expr_walk import any_child, map_children
from .json_walk import DICT_LIST_CHILD_FIELDS, DICT_SINGLE_CHILD_FIELDS


def _substitute_in_update(update, bindings: dict[str, Expr]):
    """Rewrite the Expression positions of ONE parameter update rule: the
    `when` trigger, the `expression` value form, and the `from` binding's
    `unit_conversion`. These are ordinary expression positions (esm-spec §5.4 /
    §8.5) and a substitution that skipped them would leave a stale free name
    behind exactly where a coupling edge had just renamed one."""
    changes = {}
    if update.when is not None:
        changes["when"] = substitute(update.when, bindings)
    if update.expression is not None:
        changes["expression"] = substitute(update.expression, bindings)
    if update.from_source is not None and update.from_source.unit_conversion is not None:
        changes["from_source"] = replace(
            update.from_source,
            unit_conversion=substitute(update.from_source.unit_conversion, bindings),
        )
    return replace(update, **changes) if changes else update


def _substitute_in_variable(var, bindings: dict[str, Expr]):
    """Rewrite a ModelVariable's expression positions. `replace` keeps every
    other field (shape, default_units, location, distribution, ...) -- a
    hand-listed rebuild silently drops them."""
    if var.update is None:
        return var
    if isinstance(var.update, list):
        return replace(var, update=[_substitute_in_update(r, bindings) for r in var.update])
    return replace(var, update=_substitute_in_update(var.update, bindings))


def _loop_binders(node) -> set[str]:
    """The loop symbols ``node`` binds for all of its children: its
    ``output_idx`` names, its ``ranges`` keys and its ``var`` (an integral's
    integration variable), whatever its ``op`` (esm-spec §4.3 "Shadowing").
    ``node`` is an ``ExprNode`` or its dict form."""
    if isinstance(node, dict):
        out_idx, ranges, var = node.get("output_idx"), node.get("ranges"), node.get("var")
    else:
        out_idx, ranges, var = node.output_idx, node.ranges, node.var
    out = {x for x in out_idx or () if isinstance(x, str)}
    if isinstance(ranges, dict):
        out.update(str(k) for k in ranges)
    if isinstance(var, str):
        out.add(var)
    return out


def _unshadowed(node, bindings: dict[str, Expr]) -> dict[str, Expr]:
    """``bindings`` without the names ``node`` binds as loop symbols: inside
    the node those names are its loop indices, not what the map names
    (CONFORMANCE_SPEC §2.2.3 rule 8). A dotted key is never a loop symbol, so
    it is never dropped."""
    shadowed = _loop_binders(node) & bindings.keys()
    if not shadowed:
        return bindings
    return {k: v for k, v in bindings.items() if k not in shadowed}


def equation_rhs_bindings(lhs, bindings: dict[str, Expr]) -> dict[str, Expr]:
    """``bindings`` as they apply to the right-hand side of an equation whose
    left-hand side is ``lhs``: a ``faq`` there binds its loop symbols over the
    whole equation (esm-spec §4.3)."""
    if _is_faq(lhs):
        return _unshadowed(lhs, bindings)
    return bindings


def _is_faq(node) -> bool:
    if isinstance(node, dict):
        return node.get("op") == "faq"
    return isinstance(node, ExprNode) and node.op == "faq"


def substitute(expr: Expr, bindings: dict[str, Expr]) -> Expr:
    """
    Recursively substitute variables in an expression with their bindings.

    Args:
        expr: Expression to perform substitutions on
        bindings: Dictionary mapping variable names to replacement expressions

    Returns:
        Expression with variables substituted
    """
    if expr is None:
        return None
    if isinstance(expr, str):
        # String is a variable name - substitute if binding exists
        return bindings.get(expr, expr)
    if isinstance(expr, (int, float)):
        # Numbers are unchanged
        return expr
    if isinstance(expr, ExprNode):
        # Recursively substitute in every child expression via the canonical
        # walker: ``args``, aggregate body/``filter``/``key``, integral
        # ``lower``/``upper``, and ``makearray`` values (RFC §5.1/§5.3/§5.5).
        # ``map_children`` rebuilds with ``replace`` so node metadata
        # (``name``, ``value``, ``id``, ``handler_id``, …) is carried verbatim. A previous explicit field list silently dropped them, so a
        # ``const`` table substituted through a ``param_to_var`` coupling lost
        # its ``value`` and the discretized document failed schema validation
        # with an empty ``{"op": "const", "args": []}`` node.
        inner = _unshadowed(expr, bindings)
        return map_children(expr, lambda child: substitute(child, inner))
    if isinstance(expr, dict):
        # Handle dict-form expression nodes (e.g. {"op": "+", "args": ["x", "y"]}).
        # Copy ALL keys verbatim — hand-listing keys silently dropped
        # expr/values/filter/key/name/value/... — recursing only into the
        # expression-bearing keys. The single-child slots and list slots come
        # from the shared canonical field set (``json_walk.DICT_*_CHILD_FIELDS``,
        # the dict-form mirror of expr_walk's child set) rather than being
        # re-listed here. Order is
        # immaterial — each field is rebuilt independently and every non-child
        # key is preserved verbatim by the initial ``dict(expr)`` copy.
        if "op" in expr:
            result = dict(expr)
            inner = _unshadowed(expr, bindings)
            for k in DICT_SINGLE_CHILD_FIELDS:
                if k in result:
                    result[k] = substitute(result[k], inner)
            for k in DICT_LIST_CHILD_FIELDS:
                if k in result and isinstance(result[k], list):
                    result[k] = [substitute(v, inner) for v in result[k]]
            return result
        # For other dicts, return unchanged
        return expr
    # Unknown type, return unchanged
    return expr


def substitute_in_model(model, bindings: dict[str, Expr]):
    """
    Apply substitutions to all expressions in a model.

    Args:
        model: Model object or dict to perform substitutions on
        bindings: Dictionary mapping variable names to replacement expressions

    Returns:
        New model (same type as input) with substitutions applied
    """
    # Handle dict-form models
    if isinstance(model, dict):
        import copy

        result = copy.deepcopy(model)
        # Substitute in equations
        if "equations" in result:
            for eq in result["equations"]:
                eq["rhs"] = substitute(eq["rhs"], equation_rhs_bindings(eq["lhs"], bindings))
                eq["lhs"] = substitute(eq["lhs"], bindings)
        return result

    # Typed Model object. A variable carries no `expression` from 1.0.0 -- an
    # unknown's behaviour is stated by the EQUATIONS -- so the substitution that
    # used to rewrite `var.expression` now falls out of rewriting the equations
    # below. A parameter's `update` DOES carry expression positions, so those
    # are rewritten here.
    new_variables = {
        name: _substitute_in_variable(var, bindings) for name, var in model.variables.items()
    }

    # Substitute in equations (``replace`` preserves _comment).
    new_equations = [
        replace(
            eq,
            lhs=substitute(eq.lhs, bindings),
            rhs=substitute(eq.rhs, equation_rhs_bindings(eq.lhs, bindings)),
        )
        for eq in model.equations
    ]

    # ``replace`` carries subsystems, tests, analyses, initialization_equations,
    # guesses, system_kind, continuous_events/discrete_events (and any future
    # Model field) — the previous hand-listed Model(...) rebuild dropped them.
    return replace(
        model,
        variables=new_variables,
        equations=new_equations,
        metadata=model.metadata.copy(),  # Shallow copy metadata
    )


def substitute_in_reaction_system(system, bindings: dict[str, Expr]):
    """
    Apply substitutions to all expressions in a reaction system.

    Args:
        system: Reaction system object or dict to perform substitutions on
        bindings: Dictionary mapping variable names to replacement expressions

    Returns:
        New reaction system (same type as input) with substitutions applied
    """
    # Handle dict-form reaction systems
    if isinstance(system, dict):
        import copy

        result = copy.deepcopy(system)
        # Substitute in parameters
        if "parameters" in result:
            for _param_name, param_data in result["parameters"].items():
                if "default" in param_data:
                    param_data["default"] = substitute(param_data["default"], bindings)
        # Substitute in reactions
        if "reactions" in result:
            for reaction in result["reactions"]:
                if "rate" in reaction:
                    reaction["rate"] = substitute(reaction["rate"], bindings)
        return result

    # Typed ReactionSystem object
    # Substitute in parameters. ``replace`` keeps default_units (and any
    # future Parameter field) — the previous hand-listed rebuild dropped it.
    new_parameters = []
    for param in system.parameters:
        new_value = param.value
        if not isinstance(param.value, (int, float)):
            # Parameter value is an expression
            new_value = substitute(param.value, bindings)
        new_parameters.append(replace(param, value=new_value))

    # Substitute in reactions
    new_reactions = []
    for reaction in system.reactions:
        new_rate_constant = reaction.rate_constant
        if reaction.rate_constant is not None and not isinstance(
            reaction.rate_constant, (int, float)
        ):
            # Rate constant is an expression
            new_rate_constant = substitute(reaction.rate_constant, bindings)

        new_reactions.append(
            replace(
                reaction,
                reactants=reaction.reactants.copy(),
                products=reaction.products.copy(),
                rate_constant=new_rate_constant,
                conditions=reaction.conditions.copy(),
            )
        )

    # ``replace`` carries constraint_equations, subsystems, tolerance, tests,
    # analyses, continuous_events/discrete_events (and any future field) —
    # the previous hand-listed ReactionSystem(...) rebuild dropped them.
    return replace(
        system,
        species=system.species.copy(),  # Species don't contain expressions typically
        parameters=new_parameters,
        reactions=new_reactions,
    )


def expand_equation_placeholders(equation: Equation, variable_names: list[str]) -> list[Equation]:
    """
    Expand _var placeholders in an equation to create multiple equations,
    one for each variable name in the list.

    Args:
        equation: Equation that may contain _var placeholders
        variable_names: List of variable names to substitute for _var

    Returns:
        List of equations with _var replaced by each variable name
    """
    expanded_equations = []
    for var_name in variable_names:
        # Create binding to replace _var with the actual variable name
        bindings = {"_var": var_name}
        expanded_lhs = substitute(equation.lhs, bindings)
        expanded_rhs = substitute(equation.rhs, equation_rhs_bindings(equation.lhs, bindings))
        expanded_equation = Equation(lhs=expanded_lhs, rhs=expanded_rhs)
        expanded_equations.append(expanded_equation)

    return expanded_equations


def has_var_placeholder(expr: Expr) -> bool:
    """
    Check if an expression contains _var placeholder.

    Args:
        expr: Expression to check

    Returns:
        True if expression contains _var placeholder, False otherwise
    """
    if isinstance(expr, str):
        return expr == "_var"
    if isinstance(expr, ExprNode):
        # Check recursively in every child expression — including aggregate
        # bodies, filter predicates, integral bounds, and makearray values, where
        # a ``_var`` hidden from the old args-only
        # walk escaped flatten's operator_compose expansion.
        return any_child(expr, has_var_placeholder)
    # Numbers and other types don't contain placeholders
    return False
