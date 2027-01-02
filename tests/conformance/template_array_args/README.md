# Templates applied over array arguments (`template_array_args`)

esm-spec §9.6.11: a template parameter the body reads only as a value (never
as an `index` base, an interpolation table or axis, a geometry ring or any
other operand taken whole) is *scalar-role*. When an `apply_expression_template`
application binds an array to one, the application is elementwise. It is
evaluated once per element of the array, with every array-valued scalar-role
argument read at that element, and each element is bit-identical to the scalar
application there. Only an application is lifted: the same reads written by
hand, with no template at the site, are not. This tier checks that, in every
binding with an inline-test runner and under every compiler, for the
`lib/interp.esm` templates: every element must equal the template applied to
that element's argument as a scalar, at tolerance 0.

## The fixtures

| Fixture | What it applies |
|---|---|
| `lin1d_shaped` | `linear` on a `[c]` parameter, defining an observed declared over `[c]` |
| `lin1d_unshaped` | the same, defining an observed declared without a shape, which takes `[c]` |
| `lin1d_composite` | `linear` inside larger arithmetic (`a * linear(lev) + lev`), and on an expression argument (`lev * 0.5`) |
| `lin3d` | `linear` on a `[x, y, z]` parameter |
| `lin3d_levcol` | `linear` on a `[z]` level column, alone and multiplied by a `[x, y, z]` field, so the column replicates over `x` and `y` (§4.3.4) |
| `bilin_x_array` | `bilinear` with `x` over `[c]` and `y` a scalar |
| `bilin_both_array` | `bilinear` with `x` and `y` both over `[c]` |
| `bilin_2d_grid` | `bilinear` with `x` and `y` both over `[x, y]`, defining an observed declared over `[x, y]` |
| `searchsorted_array` | `searchsorted` on a `[c]` parameter |
| `unread_param` | `double_b(a, b) = 2 b`, whose `a` the body never reads, with arrays bound to `a` and `b` over `[c]` (3 cells) and over `[one]` (1 cell). `a` is scalar-role, so the lift reads its binding at the cell as well and the per-cell `faq` holds no whole array |
| `written_out_application` | the `flatten_wire` fixture of that name: calls flattening writes out as their expansion, some elementwise and some not |
| `parameter_named_as_loop` | the `flatten_wire` fixture of that name: parameters that have the name of a loop symbol, of a definition the body references, of the body itself and of the loop around the call. Each is the argument (§9.6.3 constraint 5) |
| `array_call_beside_application`, `own_array_beside_parameter`, `array_call_spread_over_grid`, `array_faq_argument` | the `flatten_wire` fixtures of those names: calls whose value is an array, definitions that compute one, and an array-valued `faq` as an argument |
| `union_axis_order` | the `flatten_wire` fixture of that name: the axis order of a result that declares no shape |
| `interval_faq_beside_application` | array-valued `faq`s over inline intervals where they are legal beside applications: an operand, an array the definition's own body computes, and an argument of a parameter that nothing reads |

Each fixture but `unread_param`, `interval_faq_beside_application` and the `flatten_wire` ones is the template form of a document whose 1.x `fn` form
(`interp.linear`, …) gave the expected values. Every element of every
application is asserted at `t = 0`. An observed declared without a shape is
asserted through a shaped `<name>_out` that reads it element by element, since
§6.6.5 `coords` need a declared shape. The golden is the Julia interpreter's, and the
Lean model's for `unread_param` and `interval_faq_beside_application`.
The fixtures are generated from the variant pairs by a script that is not
committed. The expected values were read from the Python binding's `fn` form
under `native`, and Julia and Rust give the same bits wherever their `fn` form
runs.

## The coupled case

`coupled/template.esm` is the case §9.6.11 was written
for (its `interp.*` twin was removed with the `fn` op at esm 2.0.0). A 0-D physics component `Phys` declares `lev`, `T` and `cos_sza` as
scalars. Three `variable_map` couplings bind a gridded host's `[x, y, z]`
arrays to them, so `linear(…, lev, …)` and `bilinear(…, T, cos_sza, …)` are
per-cell lookups only after flatten. Inline tests are per-component (§6.6) and
cannot see a coupling, so this pair is not an inline-test fixture. Each
binding's own test builds it under `interpreter` and `native` and compares the
right-hand side at the initial state bit for bit:

- Julia: `test/template_array_args_test.jl`;
- Python: `tests/test_template_array_args.py`;
- Rust: `tests/template_array_args.rs`.

The same tests pin, in each binding:

- the `array_shape_mismatch` refusal of `bilinear` with `x` over `[a]` and `y`
  over `[b]`, and of `linear` with a `const` array query (an anonymous array has
  no index sets to align by);
- that a template over geometry operands (an overlap area of two rings `a`
  and `b`, both array-role) bound to arrays is not lifted;
- that a hand-written `faq` reading a shaped variable by bare name, with no
  template application, is not lifted.

## The refused form

`refused/literal_argument_definition.esm` and `refused/literal_argument_tendency.esm`
bind the literal array `[[7]]` to a parameter that the definition reads as a
value. Each binding refuses them with `array_shape_mismatch`: the array has no
index sets to say which element a cell reads. A literal array in the definition's
own body is no argument, and `declared_shape_cover` has it as a legal operand
(`*_operand_of_definition`).

`refused/interval_faq_*.esm` bind an array-valued `faq` with an output index over
an inline interval. An interval names no index set, whatever it holds, so the
array is anonymous like a literal one (esm-spec §4.3.4 rule 2, §9.6.11): over the
whole extent of `lev` (`whole`), part of it (`part`) or a stepped range
(`stepped`), beside an output index over an index set (`mixed`), inside a larger
argument (`in_argument`), computed by the argument's own definition (`computed`)
or in a definition's body (`passed_on`), in a call that flattening writes out
(`written_out`), and in a time derivative (`tendency`) and an initial condition
(`initial`).

## What is not here

- An application in a differential equation's right-hand side: §9.6.11 lets a
  binding require the application to define a variable, and every fixture does.
