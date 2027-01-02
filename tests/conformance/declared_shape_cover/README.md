# `declared_shape_cover`

What defines an arrayed unknown covers its declared shape (esm-spec §6.3
`shape`), or is refused by name.

| Right-hand side | Definition, `D(u)` | `ic(u)` |
|---|---|---|
| A `faq` over index sets of the declared shape, each at most once | aligned by name (§4.3.4 rule 1): it may leave an axis out, and repeats along it, or name the axes in another order | the same |
| A singleton output index `1` | repeats along its axis (§4.3.1) | the same |
| Any other array: a `faq` over an inline interval or over one index set twice, a `makearray`, a literal array | has the declared extent or one element on each axis, and may leave trailing axes out (§4.3.4 rule 2), or `array_shape_mismatch` | sets the cells it covers; a cell the unknown does not have is `array_shape_mismatch` (§11.4.3) |
| An operand of an elementwise operator that is such an array (§4.3.4 rule 2) | the same as when it is the whole right-hand side | has the declared extent or one element on each axis, and may leave trailing axes out, or `array_shape_mismatch` |
| More axes than the declared shape, with no names to align by | `array_shape_mismatch` | the same; so are fewer |
| An index set the declared shape lacks | `array_shape_mismatch` (§4.3.4) | the same |
| An `output_idx` that names a symbol twice | `repeated_output_index` (§4.3.1) | the same |
| An `output_idx` that names a symbol with no range | `output_index_without_range` (§4.3.1) | the same |

A stepped range covers as many elements as it has values: `[1, 2, 7]` covers an
axis of 4. As the whole of an initial condition it names cells, and its values
must be cells of the unknown (§11.4.3). Only Julia's interpreter computes such an
initial condition (#1189), so no fixture pins one.

Two initial conditions that set one cell after alignment are
`conflicting_derivative`.

Every fixture declares `[lat, lev]` with 4 and 3 elements. The extents differ so
that a value placed by position instead of by name lands on a wrong cell or
outside the array.

- `definition_covers`, `tendency_covers`, `initial_condition_covers`: every
  legal spelling, with the value of each of the 12 cells.
- `initial_condition_some_cells`: an initial condition over three of four rows,
  the fourth starting from the declared default, and one unknown set by two
  initial conditions.
- `initial_condition_solved`: the aligned spellings in equations of the
  initialization system, each reading another unknown's starting value.
- The others are refused. Each has one right-hand side that differs from a legal
  one in one respect, and `expected_fault` gives the code. Julia reports an index
  set the shape lacks as `E_TREEWALK_ARRAY_SHAPE_MISMATCH`. The foreign set is an
  interval in one initial condition and a derived set in another.
  `called_output_without_range`, over `lev` alone, names the symbol in a call: the
  definition has its parameter as the output index.
  In the `*_applied_literal_short` fixtures the literal sits in the body of a
  definition applied to an array, so the elementwise lift (§9.6.11) puts it
  inside a `faq` over the declared shape; the refusal is decided before that.

A literal array as the right-hand side of `D(u)` appears only among the refused
fixtures: Rust and Julia do not evaluate one of the declared extents either.
In each of the four positions, `*_operand_repeats` has operands with one element
on a longer axis and `*_operand_fewer_axes` operands that leave the trailing axis
out (§4.3.4 rule 2), with the value of each cell. Among them is a sum of one-cell
boxes, `k: [1, 1]` to `k: [3, 3]`, each of which repeats along the axis.
`*_operand_of_definition` has such operands computed by a definition, and
`*_operand_chosen` has them as an arm of an `ifelse`, in place and in a
definition. For a definition and an `ic(u)`, `*_operand_beside_application` has
them beside or inside an elementwise application (§9.6.11). Two more hold what
Julia refuses of a definition: `definition_operand_of_computed_definition`, whose
operand's definition computes from a literal array, and
`definition_operand_chosen_in_definition`, whose `ifelse` is in a definition; the
fixtures without those suffixes hold the rest. A literal array bound
to a parameter that is read as a value is refused; `template_array_args` has that
case.
Julia does not evaluate all of these yet (#1184). The manifest holds
`definition_operand_of_definition` and `definition_operand_chosen`, which it
evaluates, and the fifteen it refuses by code. Rust's `portable` tests and
Python's `test_operand_repeats.py` run all twenty.

`flatten` makes these refusals in every binding. `validate` makes them where the
extents are known when the document is loaded. The Go and TypeScript bindings,
which do not simulate, run the refused fixtures through `flatten` in their own
tests.
