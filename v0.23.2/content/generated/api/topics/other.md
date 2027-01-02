---
title: "Other"
description: "Stable operations not yet placed in a topic."
type: "api"
---


| Operation | Kind | Bindings | Summary |
|---|---|---|---|
| [`cell_program`](/generated/api/ref/cell_program-function) | function | Julia, Python | The program `op` at a run-time list of cells of the index sets `sets` (API_SPEC §5.8, "Evaluation at cells"), evaluated `chunk` cells at a time. |
| [`compile_kernels`](/generated/api/ref/compile_kernels) | function | Julia, Python, Rust | Compile kernel specs (API_SPEC §5.8, "Kernel specs") against `prob`'s build: each spec a `Dict` or a JSON string, `specs` a vector of them or one JSON array string. |
| [`default_forcing_set`](/generated/api/ref/default_forcing_set) | function | Julia, Python | The Problem's forcing when `rhs_program` ran — provider data, a caller's array, or the declared default broadcast over the slot's shape, and an array parameter's value — copied… |
| [`deprecated_records_per_sample_sites`](/generated/api/ref/deprecated_records_per_sample_sites) | function | Julia, TypeScript, Python, Rust, Go | The JSON pointers at which the deprecated `records_per_sample` (esm-spec §8.3, §8.5.1; removed at esm 3.0.0) is written in a loaded document, sorted (byte-order):… |
| [`element_reads`](/generated/api/ref/element_reads-function) | function | Julia, Python | Which elements of each state and of each array parameter an element of the right-hand side reads (API_SPEC §5.8, "Element reads"), as rules in the output's own indices. |
| [`forcing_epoch`](/generated/api/ref/forcing_epoch) | function | Julia, Python | The set's epoch: unique in the process, never reused. |
| [`forcing_from_sample`](/generated/api/ref/forcing_from_sample) | function | Julia, Python, Rust | The buffer of the data-fed parameter `name` built from one `provider_sample` result: the check and conversion `esm_problem` applies to the sample of every provider it binds whole… |
| [`forcing_set`](/generated/api/ref/forcing_set-function) | function | Julia, Python | A forcing set for `x` (API_SPEC §5.8): `bufs` holds one buffer per `forcing_slots``(x)` entry, in slot order, each of `prod(shape)` elements read in linear (column-major) order. |
| [`halo`](/generated/api/ref/halo) | function | Julia, Python | The halo report (API_SPEC §5.8): for every state the operator reads and every cut or face index set on its shape, `(variable, set) => (lo, hi)`, how far the owned output reaches… |
| [`initial_state`](/generated/api/ref/initial_state) | function | Python, Rust | The state the Problem integrates from, in the order of its element names. |
| [`is_stripped`](/generated/api/ref/is_stripped) | function | Julia, Python | Whether `strip` removed anything from `prob`; `solve` and `init` refuse it then (`stripped_problem_not_solvable`). |
| [`kernel_layout`](/generated/api/ref/kernel_layout) | function | Julia, Python | One block per output, in spec order; a map kernel's is the `u` layout. |
| [`lane_layout`](/generated/api/ref/lane_layout-function) | function | Julia, Python | The `u`/`aux` lane layout (API_SPEC §5.8, "Lanes"): element `e` of variable `v` for lane `l` of an `L`-lane batch is at slot `(offset_v + e - 1)·L + l`. |
| [`lanes`](/generated/api/ref/lanes) | function | Julia, Python | The operator over a run-time list of cells (`kind = :cells`, `sets` every index set of the written variables' shape) or columns (`kind = :columns`, `sets` the horizontal sets)… |
| [`lower_powers`](/generated/api/ref/lower_powers) | function | Julia, Python, Rust | The power-lowering pass over a document's JSON (esm-libraries-spec §2.5.14, "Power lowering"): every `^` node of `doc`, wherever it sits, whose exponent is a literal the pass… |
| [`lowers_exponent`](/generated/api/ref/lowers_exponent) | function | Julia, Python, Rust | Whether the power-lowering pass (esm-libraries-spec §2.5.14) rewrites a power whose exponent is the literal `c`. |
| [`optimization_passes`](/generated/api/ref/optimization_passes) | function | Julia, Python, Rust | The optimization passes of this binding, in the order a build runs them (esm-libraries-spec §2.5.14): the document passes, then the native compiler's backend passes. |
| [`parameter_vector`](/generated/api/ref/parameter_vector) | function | Julia, Python | The parameter vector of `prog` in `parameters` order: each entry the override named for it, else its default. |
| [`pass_switches`](/generated/api/ref/pass_switches) | function | Julia, Python | Check a set of optimization-pass switches without building anything, and return them as `esm_problem(…; passes)` takes them: a validated `name => on` map. |
| [`precision_source`](/generated/api/ref/precision_source) | function | Julia, TypeScript, Python, Rust, Go | Return the declared element type or `"unspecified"` (esm-spec §11.3.3). |
| [`reads_at_cells`](/generated/api/ref/reads_at_cells) | function | Julia, Python | The elements the outputs at `cells` read, per state and array parameter. |
| [`reject_solver_external_pre_v13`](/generated/api/ref/reject_solver_external_pre_v13) | function | Julia, TypeScript, Python, Rust, Go | Reject `solver.external` in a file declaring `esm` &lt; 1.3.0. |
| [`reject_solver_time_span_pre_v13`](/generated/api/ref/reject_solver_time_span_pre_v13) | function | Julia, TypeScript, Python, Rust, Go | Reject `solver.time_span` in a file declaring `esm` &lt; 1.3.0. |
| [`replace_forcing`](/generated/api/ref/replace_forcing) | function | Julia, Python | A new set with a new epoch: `fs` with its 1-based `slot` holding `buf`, every other buffer shared. |
| [`resolve_time_span`](/generated/api/ref/resolve_time_span) | function | Julia, TypeScript, Python, Rust, Go | The interval to simulate `file` over, most specific first (esm-spec §2.2.7): |
| [`restrict`](/generated/api/ref/restrict) | function | Julia, Python | The operator restricted to one tile (API_SPEC §5.8, "Tile semantics"): `owned` and `storage` give one inclusive range per cut axis (`"lon" => 17:32`), in global coordinates,… |
| [`rhs_program`](/generated/api/ref/rhs_program-function) | function | Julia, Python, Rust | The Problem's right-hand side as a program value (API_SPEC §5.8): the whole model over the whole domain, with `u` every state of the Problem (in the Problem's flat layout) and… |
| [`select`](/generated/api/ref/select) | function | Julia, Python | The program of one operator (API_SPEC §5.8, "Selection"): every flattened equation keeps the contributions whose #539 origins intersect `terms` (a vector of `TermOrigin`, matched… |
| [`simplify_expressions`](/generated/api/ref/simplify_expressions) | function | Julia, Python, Rust | Simplify resolved document JSON or a standalone expression. |
| [`solver_external_location`](/generated/api/ref/solver_external_location) | function | Julia, TypeScript, Python, Rust, Go | Where the document's `solver.external` points (esm-spec §2.2.6), or `nothing` when its `solver` block carries no `external`. |
| [`stripped`](/generated/api/ref/stripped) | function | Julia, Python, Rust | What `strip` removed from `prob` (API_SPEC §5.8), flattened and namespaced. |
| [`tile_layout`](/generated/api/ref/tile_layout-function) | function | Julia, Python | The `u`/`aux` layout of a whole-domain program or a tile (API_SPEC §5.8, "Layouts"). |
| [`time_origin`](/generated/api/ref/time_origin) | function | Julia, Python, Rust | The time origin in seconds from the POSIX epoch: the instant `domain.temporal.reference_time` — else `domain.temporal.start`, else the epoch itself — names, as `W₀ + f₀`, whole… |
| [`timestamp_to_seconds`](/generated/api/ref/timestamp_to_seconds) | function | Julia, Python, Rust | `timestamp`, an RFC 3339 UTC timestamp (`YYYY-MM-DDThh:mm:ss[.f]Z` — the `solver.time_span` bound form), as seconds from the time origin of `file` or of `domain` (typed, raw JSON… |
| [`axis_read`](/generated/api/ref/axis_read) | type | Julia, Python, Rust | The elements read along one axis of a variable. |
| [`cell_elements`](/generated/api/ref/cell_elements) | type | Julia, Python, Rust | The elements of one variable a list of cells reads (`reads_at_cells`): `at`, ascending 1-based column-major positions within the variable, or `nothing` for every element; and… |
| [`cell_program`](/generated/api/ref/cell_program-type) | type | Python, Rust | An operator at a list of cells, on buffers over the whole domain. |
| [`contribution`](/generated/api/ref/contribution) | type | Julia, TypeScript, Python, Rust, Go | One summand of a flattened equation's right-hand side, with its authors. |
| [`decomposition`](/generated/api/ref/decomposition) | type | Julia, Python, Rust | A horizontal decomposition (API_SPEC §5.8): the index sets a tiling cuts, each with its period (`nothing` when the axis is not periodic; otherwise the axis's global extent), and… |
| [`document_format`](/generated/api/ref/document_format) | type | TypeScript, Python, Rust, Go | Which source format a document is written in. |
| [`element_read`](/generated/api/ref/element_read) | type | Julia, Python, Rust | One read (API_SPEC §5.8, "Element reads"): the elements `output` reads of `variable` (`kind`: `:state` or `:parameter`), for the output elements in `cells`, which gives the index… |
| [`element_reads`](/generated/api/ref/element_reads-type) | type | Julia, Python, Rust | The report of `element_reads`: `reads`, a vector of `ElementRead`, and `evaluations`, the number of subscript evaluations it took, which is what its cost is measured by. |
| [`forcing_set`](/generated/api/ref/forcing_set-type) | type | Julia, Python, Rust | The forcing inputs of an evaluation (API_SPEC §5.8): one column-major buffer per `forcing_slots` entry, in slot order, and an epoch no other set in the process carries. |
| [`forcing_slot`](/generated/api/ref/forcing_slot) | type | Julia, Python, Rust | One buffer of a `ForcingSet` (`forcing_slots`): the flattened `name`, its resolved `shape` (empty for a 0-d input) and its `kind`: `:forcing` (an externally fed parameter: its… |
| [`kernel`](/generated/api/ref/kernel) | type | Julia, Python, Rust | A compiled kernel (API_SPEC §5.8, "Strip and expose"). |
| [`kernel_block`](/generated/api/ref/kernel_block) | type | Julia, Python, Rust | One output's block of a kernel's `out` (`offset` 1-based). |
| [`kernel_set`](/generated/api/ref/kernel_set) | type | Julia, Python, Rust | The kernels of one `compile_kernels` call: `ks["name"]`, with one `u` layout (`state_layout`), one `z` layout (`z_layout`), one parameter vector (`parameters`,… |
| [`kernel_workspace`](/generated/api/ref/kernel_workspace) | type | Julia, Rust | A kernel's buffers, one per concurrent caller. |
| [`lane_block`](/generated/api/ref/lane_block) | type | Python, Rust | One variable: the index sets that are not lane sets, their extents, and the offset, counted from zero in units of the number of lanes. |
| [`lane_layout`](/generated/api/ref/lane_layout-type) | type | Python, Rust | The blocks of `u` and `aux`, the lane sets in the order a cell list gives them, and the length of each buffer for one lane. |
| [`lane_program`](/generated/api/ref/lane_program) | type | Python, Rust | An operator over `capacity` lanes, each one cell or one column. |
| [`param_slot`](/generated/api/ref/param_slot) | type | Julia, Python, Rust | One entry of a program's parameter vector (`parameters`): the flattened parameter `name` and its declared `default` (`nothing` when it declares none). |
| [`pass_info`](/generated/api/ref/pass_info) | type | Julia, Python, Rust | One optimization pass ([`optimization_passes`]): |
| [`pass_record`](/generated/api/ref/pass_record) | type | Julia, Python, Rust | What one pass did in one build: `name`, `level` (`:document` or `:backend`), `backend` (the backend a backend pass ran for, `:native` or `:xla`; `nothing` for a document pass),… |
| [`placeholder`](/generated/api/ref/placeholder) | type | Rust, Go | The declaration of the placeholder `_var` in an operator model (esm-spec §6.4, "Axes of `_var`"; esm 2.8.0). |
| [`read_run`](/generated/api/ref/read_run) | type | Julia, Python, Rust | Output indices `lo:hi`, each reading one element along an axis: the output index plus `at` when `kind` is `:offset`, element `at` when it is `:element`. |
| [`rhs_program`](/generated/api/ref/rhs_program-type) | type | Python, Rust | The right-hand side of a Problem over its whole domain, or the part of it that `select` kept. |
| [`rhs_selection`](/generated/api/ref/rhs_selection) | type | Julia, Rust | Writable state names and term origins passed to `select`. |
| [`solver_time_span`](/generated/api/ref/solver_time_span) | type | Julia, Python, Rust, Go | The `solver.time_span` interval (esm-spec §2.2.7): the period the document is meant to be simulated over. |
| [`state_block`](/generated/api/ref/state_block) | type | Julia, Python, Rust | One block of a program's `u` (`state_layout`): the flattened state `name`, the 1-based `offset` of its first element, and its `shape` (empty for a 0-d state). |
| [`stripped_constructs`](/generated/api/ref/stripped_constructs) | type | Julia, Python, Rust | What `esm_problem(…; strip)` removed (API_SPEC §5.8, "The stripped object"): the events, the stripped parameter updates, the residuals of the implicit equations, and the `z`… |
| [`subsystem_ref`](/generated/api/ref/subsystem_ref) | type | Julia, Rust | Unresolved reference to an external ESM file used as a subsystem (esm-spec §4.7). |
| [`term_origin`](/generated/api/ref/term_origin) | type | Julia, TypeScript, Python, Rust, Go | Who authored one `Contribution`. |
| [`tile_block`](/generated/api/ref/tile_block) | type | Python, Rust | One variable in a buffer: `storage` and `owned` give one range for each of its index sets, and `strides` are in elements. |
| [`tile_layout`](/generated/api/ref/tile_layout-type) | type | Python, Rust | The blocks of `u` and `aux`, and the length of each. |
| [`tile_program`](/generated/api/ref/tile_program) | type | Python, Rust | An operator over an owned box, on buffers that cover a storage box. |
| [`time_point`](/generated/api/ref/time_point) | type | Rust, Go | One bound of a `SolverTimeSpan`, kept in its authored form. |
| [`validation_warning`](/generated/api/ref/validation_warning) | type | Julia, TypeScript, Python, Rust, Go | An advisory validation finding that is not about units: a stable diagnostic `code`, the JSON `path` it concerns and a `message`. |
| [`variable_bound`](/generated/api/ref/variable_bound) | type | Rust, Go | One bound of a model variable (esm-spec §6.3.2): the `lb` or `ub` field. |
| [`couple_additive_no_tendency_error`](/generated/api/ref/couple_additive_no_tendency_error) | error | Julia, TypeScript, Python, Go | Raised when a `couple` connector equation applies the `additive` transform (the default when `transform` is empty) to a variable with no tendency `D(to)` to add to: a parameter,… |
| [`couple_replacement_not_algebraic_error`](/generated/api/ref/couple_replacement_not_algebraic_error) | error | Julia, TypeScript, Python, Go | Raised when a `couple` connector equation applies the `replacement` transform to a variable with no algebraic value to replace: one with a tendency `D(to)` (its value is the… |
| [`placeholder_axis_missing_error`](/generated/api/ref/placeholder_axis_missing_error) | error | Julia, TypeScript, Python, Go | Raised when a state that an operator model is composed onto lacks an index set that the model's `placeholder` declares for `_var` (esm-spec §6.4, "Axes of `_var`"). |
| [`placeholder_instance_ambiguous_error`](/generated/api/ref/placeholder_instance_ambiguous_error) | error | Julia, TypeScript, Python, Go | Raised when a reference gives the authored name of an intermediate of an operator model that has several instances (esm-spec §6.4, "Intermediate equations", point 5). |
| [`placeholder_scope_name_taken_error`](/generated/api/ref/placeholder_scope_name_taken_error) | error | Julia, TypeScript, Python, Go | Raised when an operator model has both an unknown that depends on `_var` and a subsystem whose key is the first segment of a matched state's name, so a path below that key could… |
| [`placeholder_unknown_not_repeated_error`](/generated/api/ref/placeholder_unknown_not_repeated_error) | error | Julia, TypeScript, Python, Go | Raised when an operator model composed onto several states has an unknown that depends on `_var` and is no observed, or an event or update handler that reads or sets an… |
| [`unit_finding_dimensionless_literal`](/generated/api/ref/unit_finding_dimensionless_literal) | constant | Julia, Python, Rust, Go | The `UnitWarning.code` of a check site that the current neutral-literal rule passes or skips but that fails once a bare numeric literal is read as dimensionless at scale 1… |

[All topics](/generated/api)
