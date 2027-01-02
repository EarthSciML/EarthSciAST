/**
 * Central registry of the diagnostic code STRINGS emitted by this binding, plus
 * a neutral diagnostic base class.
 *
 * Cross-binding contract — values must never change; see Python `ErrorCode`
 * enum (`pkg/earthsci-ast-py/src/earthsci_ast/error_handling.py`). These strings
 * are pinned by the shared conformance fixtures: every value below equals, byte
 * for byte, a literal currently emitted somewhere in `src/`. This module only
 * CENTRALIZES the references — it does not (and must not) change any emitted
 * string. Adding a new diagnostic means adding an entry here AND coordinating
 * the value across every binding.
 *
 * Keys are the SCREAMING_SNAKE_CASE form of the value (mirroring the Python
 * enum) so a reference reads as `ERROR_CODES.UNDEFINED_VARIABLE`.
 */
export const ERROR_CODES = {
  // ---- validation: structural validators + unit analysis (validate.ts,
  //      units.ts; emitted as `code: '...'` on a ValidationError) ----
  ANALYSIS: 'analysis',
  CIRCULAR_DEPENDENCY: 'circular_dependency',
  DIMENSIONAL_MISMATCH: 'dimensional_mismatch',
  // ---- F-6 static aggregate / coupling semantics (model-checks.ts,
  //      coupling-checks.ts). Statically decidable from the SINGLE document,
  //      pinned as STRUCTURAL findings by tests/invalid/expected_errors.json.
  //      Values coordinated across all bindings (Julia/Rust/Python/Go/TS). ----
  //
  // `join_key_invalid_type` — a `faq` value-equality `join` whose key
  //   columns come from a categorical index set with a FLOAT or NULL member
  //   (floats aren't portably equality-comparable; null is unmatchable).
  //   RFC semiring-faq-unified-ir §5.3 / §5.7 rule 1.
  JOIN_KEY_INVALID_TYPE: 'join_key_invalid_type',
  // `join_key_kind` — an `on` key naming a RAGGED or DERIVED range directly
  //   (loop symbol or index-set name), which has no agreed key value per position. CONFORMANCE_SPEC
  //   §5.5.8.
  JOIN_KEY_KIND: 'join_key_kind',
  // `join_side_ambiguous` — an `on` key for which the DOCUMENT does not
  //   determine a range symbol: its index set is drawn by more than one of the
  //   node's ranges and the clause names no `syms`. CONFORMANCE_SPEC §5.5.8.
  JOIN_SIDE_AMBIGUOUS: 'join_side_ambiguous',
  // `join_syms_unknown_symbol` — a `join.syms` entry that is not a range symbol
  //   of the node. CONFORMANCE_SPEC §5.5.8.
  JOIN_SYMS_UNKNOWN_SYMBOL: 'join_syms_unknown_symbol',
  // `domain_unit_mismatch` — an `identity`-transform `variable_map` coupling
  //   whose `from`/`to` variables carry declared, non-empty, DIFFERENT units
  //   (esm-spec §4.7.6). `param_to_var` / `conversion_factor` are exempt.
  DOMAIN_UNIT_MISMATCH: 'domain_unit_mismatch',
  // `couple_multiplicative_no_tendency` — a `couple` connector equation whose
  //   `transform` is `multiplicative` names a `to` target with no `D(to)`
  //   tendency in the flattened system: a parameter, an observed, an algebraic
  //   unknown, or an undefined name. esm-spec §10.3 and esm-libraries-spec
  //   §4.7.2 both define `multiplicative` against the target's EXISTING ODE RHS,
  //   so there is nothing to multiply and the operation has no meaning. A
  //   library MUST raise rather than silently drop the connector equation —
  //   dropping it is a wrong answer delivered quietly: the document declares a
  //   coupling, the flattened system carries no trace of it, and nothing
  //   downstream can tell "applied" from "ignored". `additive` is refused the
  //   same way, with `couple_additive_no_tendency`. Raised from flatten.ts as
  //   CoupleMultiplicativeNoTendencyError.
  COUPLE_MULTIPLICATIVE_NO_TENDENCY: 'couple_multiplicative_no_tendency',
  // `couple_additive_no_tendency` — a `couple` connector equation whose
  //   `transform` is `additive` (or absent) names a `to` target with no `D(to)`
  //   tendency: a parameter, an observed, an algebraic unknown, an unknown with
  //   no equation, or an undefined name. esm-spec §10.3 and esm-libraries-spec
  //   §4.7.2 define `additive` against an EXISTING tendency; the term neither
  //   creates one nor is dropped. Raised from flatten.ts as
  //   CoupleAdditiveNoTendencyError.
  COUPLE_ADDITIVE_NO_TENDENCY: 'couple_additive_no_tendency',
  // `couple_replacement_not_algebraic` — a `couple` connector equation whose
  //   `transform` is `replacement` names a `to` target that is not an unknown
  //   (state or observed) without a tendency: a parameter, an undeclared name,
  //   or an unknown with a `D(to)` equation (esm-spec §10.3, esm-libraries-spec
  //   §4.7.2). Raised from flatten.ts as CoupleReplacementNotAlgebraicError.
  COUPLE_REPLACEMENT_NOT_ALGEBRAIC: 'couple_replacement_not_algebraic',
  // `operator_compose_no_merge` — ERROR (esm-libraries-spec §4.7.1 step 5). An
  //   `operator_compose` entry merged NONE of the equations `systems[1]`
  //   authored, which makes it indistinguishable from an entry that is not
  //   there: the operator integrates a private decoupled system from its own
  //   defaults, the other system receives no contribution, and the only evidence
  //   is a state count one too high. An operator that genuinely contributes only
  //   states of its own declares that with `require_match: false` and is then
  //   permitted. Raised from flatten.ts as OperatorComposeNoMergeError.
  OPERATOR_COMPOSE_NO_MERGE: 'operator_compose_no_merge',
  // `operator_compose_partial_merge` — WARNING. Some but not all of
  //   `systems[1]`'s equations landed. Unlike a zero merge this is
  //   indistinguishable from an operator that legitimately contributes states of
  //   its own ALONGSIDE the ones it does merge, so the format cannot call it a
  //   defect; an author who knows better says so with `require_match`.
  OPERATOR_COMPOSE_PARTIAL_MERGE: 'operator_compose_partial_merge',
  // `operator_compose_require_match_unmatched` — an `operator_compose` entry
  //   declared `require_match: true` and one of `systems[1]`'s equations found
  //   no equation of `systems[0]` to land on. A PARTIAL match fails too: there
  //   is no "some is enough" reading an author could rely on. Raised from
  //   flatten.ts as OperatorComposeRequireMatchError.
  OPERATOR_COMPOSE_REQUIRE_MATCH_UNMATCHED: 'operator_compose_require_match_unmatched',
  // `operator_compose_ambiguous_bare_name` — the bare-name fallback (§4.7.1
  //   step 3) would unify two STATE variables. Each carries its own INITIAL
  //   CONDITION and the merge keeps only one, so the choice decides what the
  //   flattened system integrates from — and the document, which bound them on a
  //   shared local name alone, has not expressed it. Deciding it silently is how
  //   flipping an entry's `systems` order came to change the answer. A match
  //   where only ONE side is a state is not ambiguous: the state owns the
  //   quantity. Raised from flatten.ts as OperatorComposeAmbiguousBareNameError.
  OPERATOR_COMPOSE_AMBIGUOUS_BARE_NAME: 'operator_compose_ambiguous_bare_name',
  // The intermediates of an operator model that depend on `_var`, one instance
  //   per matched state (esm-spec §6.4, "Intermediate equations"): a reference
  //   gives the authored name of one with several instances; the instances'
  //   scope is a subsystem's; an unknown that is no observed, or an event or
  //   update handler, would have to be repeated. Raised from flatten.ts.
  PLACEHOLDER_INSTANCE_AMBIGUOUS: 'placeholder_instance_ambiguous',
  PLACEHOLDER_SCOPE_NAME_TAKEN: 'placeholder_scope_name_taken',
  PLACEHOLDER_UNKNOWN_NOT_REPEATED: 'placeholder_unknown_not_repeated',
  // `placeholder_axis_missing` — a matched state lacks an index set that the
  //   operator model's `placeholder` declares (esm-spec §6.4, "Axes of `_var`").
  PLACEHOLDER_AXIS_MISSING: 'placeholder_axis_missing',
  // `placeholder_version_too_old` — a model carries `placeholder` in a file
  //   declaring esm < 2.8.0 (esm-spec §6.4, version gate).
  PLACEHOLDER_VERSION_TOO_OLD: 'placeholder_version_too_old',
  // `relational_node_in_continuous` — a relational / value-invention
  //   `faq` (`distinct: true` under `bool_and_or`) whose `key`/`expr`
  //   reads a declared STATE variable, so the cadence partition would class the
  //   node CONTINUOUS — forbidden on the hot path (CONFORMANCE_SPEC §5.7 guard 2).
  RELATIONAL_NODE_IN_CONTINUOUS: 'relational_node_in_continuous',
  // `derived_index_set_unmaterialized` — an expression ranges over a
  //   `kind: "derived"` index set whose producer could not be materialized at
  //   build (esm-spec §9.6.6). Registered for the cross-binding vocabulary; this
  //   binding has no simulator, so nothing here raises it.
  DERIVED_INDEX_SET_UNMATERIALIZED: 'derived_index_set_unmaterialized',
  // `value_invention_key_out_of_range` — a `distinct` key or value-invention
  //   `join` column evaluates to NaN at build (a lib/relational.esm key
  //   template's out-of-range component; esm-spec §9.6.6). Registered for the
  //   cross-binding vocabulary; this binding has no simulator, so nothing here
  //   raises it.
  VALUE_INVENTION_KEY_OUT_OF_RANGE: 'value_invention_key_out_of_range',
  // `undefined_index_set` — a `faq` `ranges` entry `{ from: NAME }`
  //   naming an index set absent from the document `index_sets` registry
  //   (RFC semiring-faq-unified-ir §5.2; no implicit interval is inferred).
  UNDEFINED_INDEX_SET: 'undefined_index_set',
  // `ragged_values_not_gathered` — a `faq` that is not a value-invention node
  //   ranges over a `kind: "ragged"` index set, but its body never reads that
  //   set's `values` array. The range binds the POSITION k in 1..offsets[parent],
  //   not a member, so the body reads positions where the author meant members
  //   (esm-spec §4.3.1 "Ragged ranges").
  RAGGED_VALUES_NOT_GATHERED: 'ragged_values_not_gathered',
  // `faq_bare_array_operand` — a `faq`'s `expr` or `filter` reads a variable
  //   declared with a non-empty `shape` by BARE name in an elementwise position.
  //   The node names its axes by its range symbols, so the read must say which
  //   ones: `index(v, i, …)` (esm-spec §4.3.1, issue #441).
  FAQ_BARE_ARRAY_OPERAND: 'faq_bare_array_operand',
  // `faq_array_body` — a `faq` with no output index has a computed or literal
  //   array in its `expr` or `filter`, refused at build (esm-spec §4.3.1).
  //   Registered for the cross-binding vocabulary; this binding has no
  //   simulator, so nothing here raises it.
  FAQ_ARRAY_BODY: 'faq_array_body',
  // `repeated_output_index` — a `faq`'s `output_idx` names one symbol more than
  //   once. A symbol names one loop, so two output axes would share one index
  //   (esm-spec §4.3.1).
  REPEATED_OUTPUT_INDEX: 'repeated_output_index',
  // `output_index_without_range` — a `faq`'s `output_idx` names a symbol with no
  //   `ranges` entry (esm-spec §4.3.1), in a node that is no value invention,
  //   whose `key` or `distinct` makes the axis.
  OUTPUT_INDEX_WITHOUT_RANGE: 'output_index_without_range',
  // `invalid_broadcast_fn` — a `broadcast` node's `fn` is absent, does not name
  //   a SCALAR operator, or is applied to an argument count that operator's
  //   §4.2 arity does not admit (esm-spec §4.3.4 / §9.6.6). `broadcast` is the
  //   one op whose OPERATOR is carried as data, so no `op`-keyed check reaches
  //   it and an unchecked `fn` is discarded silently rather than failing.
  //   Loading MUST fail.
  INVALID_BROADCAST_FN: 'invalid_broadcast_fn',
  // `array_shape_mismatch` — an operand of an array-level expression is
  //   declared over an index set the result is not shaped over (esm-spec
  //   §4.3.4 / CONFORMANCE_SPEC §7.1). Operands align by index-set NAME: one
  //   declared over a SUBSET of the result's sets broadcasts along the missing
  //   axes and axis ORDER is immaterial, but one carrying an EXTRA set has no
  //   axis to align to. Both shapes are declared, so this is static — a hard
  //   error, not a warning and not a runtime concern.
  ARRAY_SHAPE_MISMATCH: 'array_shape_mismatch',
  // `observed_cycle` — a dependency cycle among a model's OBSERVED unknowns
  //   (esm-spec §4.9.6): each observed on the cycle is defined by an equation
  //   whose RHS names the next, so no evaluation order satisfies every
  //   definition. Decidable from the equations alone — no shapes, no values, no
  //   solver — so it is a HARD error at the structural layer in every binding,
  //   executing or not, rather than a surprise at build time.
  //   Pinned at `/models/<M>`: a cycle belongs to no single equation, exactly as
  //   `equation_count_mismatch` belongs to no single one. `details.cycle` is the
  //   path in traversal order with the entry node repeated to close it — a PATH,
  //   so it is ordered semantically rather than by the §7.1.0 sort.
  //   The self-edge of a §4.3.1.1 recurrence CANDIDATE is not one of these edges
  //   and is dropped; every other self-reference (a scalar `x ~ x + 1`, a bare
  //   `s ~ s + 1`) has no axis to fold along, is a cycle of length one, and IS
  //   reported here. Distinct from `circular_dependency`, which is a cycle among
  //   MODELS reached through scoped references.
  OBSERVED_CYCLE: 'observed_cycle',
  // `ambiguous_output_name` — an output name that matches no variable exactly
  //   and whose last dotted segment is shared by more than one variable
  //   (CONFORMANCE_SPEC §5.17.4). This binding has no output derivation; the
  //   entry exists because the code vocabulary is uniform across bindings.
  AMBIGUOUS_OUTPUT_NAME: 'ambiguous_output_name',
  // `recurrence_not_wellfounded` — a causal self-read (esm-spec §4.3.1.1) that
  //   is not strictly earlier along exactly ONE of its aggregate's output axes:
  //   a read provably at the same cell or later on its axis (`k`, `k+c`), an
  //   index argument that is not affine in its frame symbol with coefficient 1
  //   (a bare constant, `2*k`, another axis's symbol), an offset on more than
  //   one axis, two self-reads disagreeing on the axis, or a BARE read of the
  //   variable in its own RHS (which names the whole array, and the whole array
  //   does not exist while the recurrence sweeps it).
  //   Hard error in EVERY binding, executing or not (CONFORMANCE_SPEC §5.19.5):
  //   this binding evaluates no array numerics, and rejection parity is the one
  //   part of the construct it implements. The pre-1.0 behaviour was a
  //   plausible WRONG NUMBER, which is why none of these is a warning.
  RECURRENCE_NOT_WELLFOUNDED: 'recurrence_not_wellfounded',
  // `recurrence_unsupported_form` — a causal self-read the format cannot
  //   SEQUENCE, as opposed to one it can prove wrong (esm-spec §4.3.1.1). Two
  //   shapes: the self-read is reachable only through a construct whose operand
  //   is consumed WHOLE — a `makearray` region value, or a `reshape` /
  //   `transpose` / `concat` / `broadcast` / `apply_operator` operand
  //   — so no cell-by-cell sweep can supply it; or the equation declares no cell
  //   frame to sweep (its RHS is not a `faq` over the variable's axes and
  //   its LHS is not the §4.3 indexed-`faq` form).
  //   The `makearray` case is worth naming separately because §4.3.2's overlap
  //   rule ("later entries overwrite earlier ones") reads like a licence to
  //   define cell `k` from cell `k-1`. It is not: region order fixes which write
  //   WINS, not the order cells are EVALUATED in, and a region's value
  //   expression is evaluated once for the whole region.
  RECURRENCE_UNSUPPORTED_FORM: 'recurrence_unsupported_form',
  // `recurrence_group_axis_mismatch` — the members of a recurrence group
  // (esm-spec §4.3.1.2) do not share one cell frame and one recurrence axis.
  RECURRENCE_GROUP_AXIS_MISMATCH: 'recurrence_group_axis_mismatch',
  // `indexed_definition_unsupported_form` — a bare-index observed definition
  //   `index(V, k…) ~ rhs` outside the runnable form of esm-spec §6.3.1 (the RHS
  //   is not a `faq` whose `output_idx` names the subscripts in order). Raised
  //   by the simulating bindings when a model is built; this binding does not
  //   simulate and never raises it. It is registered because the §9.6.6 code
  //   table is cross-language uniform.
  INDEXED_DEFINITION_UNSUPPORTED_FORM: 'indexed_definition_unsupported_form',
  // `unsupported_construct` — a continuous or discrete event, or an implicit
  //   equation (an expression LHS), reached an evaluator that cannot run it
  //   (esm-spec §9.6.6).
  //   This binding does not simulate, so it never raises it; the entry keeps
  //   the §9.6.6 vocabulary uniform across the five registries.
  UNSUPPORTED_CONSTRUCT: 'unsupported_construct',
  // `callback_unregistered` — an equation reads a `callback` coupling
  //   variable and no callback supplies it at construction (esm-spec §9.6.6).
  //   This binding does not simulate, so it never raises it.
  CALLBACK_UNREGISTERED: 'callback_unregistered',
  // `data_source_unbound` — a DATA-FED parameter (an `update` of
  //   `kind: "data"`, esm-spec §5.4/§8.5) reached a build with NOTHING bound
  //   to it: no provider object, no loaded array, no caller-supplied `p` value
  //   (esm-spec §9.6.6, CONFORMANCE_SPEC §5.46). The complement of
  //   `data_source_undefined` below, which this binding does raise: that one is
  //   the validator's finding about an `update.source` naming no declared
  //   entry, this one is the build's finding about a source that resolves and
  //   that nothing supplied data for. Refused rather than evaluated at the
  //   parameter's `default`, which produces a whole trajectory under the label
  //   of a rate the document says comes from a file. This binding does not
  //   simulate, so it never raises it; the entry keeps the §9.6.6 vocabulary
  //   uniform across the five registries.
  DATA_SOURCE_UNBOUND: 'data_source_unbound',
  // `data_source_reader_unresolved` — `providers_from_document` was to build a
  //   data source (one the caller named, or, when it named none, one a
  //   parameter reads) that declares no `metadata.esio_format` (esm-spec
  //   §8.1.1). Refused, never skipped: a skipped source leaves its consumers on
  //   their `default`. This binding builds no providers, so it never raises
  //   it; the entry keeps the §9.6.6 vocabulary uniform across the registries.
  DATA_SOURCE_READER_UNRESOLVED: 'data_source_reader_unresolved',
  // `compiler_unknown` / `compiler_unavailable` / `compiler_refused_rule` —
  //   the three ways naming a compiler can fail (API_SPEC §5.8,
  //   esm-libraries-spec §2.5.10). `esm_problem(..., compiler=...)` draws from a
  //   closed vocabulary (`interpreter`, `native`, `xla`, `mtk`, `sympy`,
  //   `jax`): the value is outside it; it is inside it but this binding, build
  //   or process cannot provide it; or the chosen compiler cannot run this
  //   document and names the rule it refused. None is ever answered by running a
  //   different compiler. This binding does not simulate, so it never raises any
  //   of them; the entries keep the §9.6.6 vocabulary uniform across the five
  //   registries.
  COMPILER_UNKNOWN: 'compiler_unknown',
  COMPILER_UNAVAILABLE: 'compiler_unavailable',
  COMPILER_REFUSED_RULE: 'compiler_refused_rule',
  // `range_halo_insufficient` / `range_global_locality` /
  //   `range_selection_writes_incomplete` / `range_box_invalid` — the refusals
  //   of operator selection, tiles and lanes (API_SPEC §5.8, "Range-restricted
  //   right-hand sides"). This binding does not simulate, so it never raises
  //   any of them; the entries keep the §9.6.6 vocabulary uniform across the
  //   five registries.
  RANGE_HALO_INSUFFICIENT: 'range_halo_insufficient',
  RANGE_GLOBAL_LOCALITY: 'range_global_locality',
  RANGE_SELECTION_WRITES_INCOMPLETE: 'range_selection_writes_incomplete',
  RANGE_BOX_INVALID: 'range_box_invalid',
  // `stripped_problem_not_solvable` / `kernel_output_unresolved` /
  //   `affect_reads_post_value` — strip and expose (API_SPEC §5.8). This
  //   binding does not simulate, so it never raises them; the entries keep the
  //   §9.6.6 vocabulary uniform across the five registries.
  STRIPPED_PROBLEM_NOT_SOLVABLE: 'stripped_problem_not_solvable',
  KERNEL_OUTPUT_UNRESOLVED: 'kernel_output_unresolved',
  AFFECT_READS_POST_VALUE: 'affect_reads_post_value',
  EQUATION_COUNT_MISMATCH: 'equation_count_mismatch',
  // `event_affects_parameter` — an event `affects` LHS names a PARAMETER
  //   (esm-spec §5.4). From 1.0.0 events affect UNKNOWNS ONLY: a parameter that
  //   changes during a run declares its own `update` block, so the
  //   `discrete_parameters` list and the event `functional_affect` are gone and
  //   there is nothing left for an event to write a parameter through. Fires
  //   from a model `discrete_events` / `continuous_events` block or from an
  //   `event` coupling entry — it keys off the AFFECTS TARGET, not the trigger.
  //   Replaces `invalid_discrete_param` and `undeclared_discrete_parameter`,
  //   which asked whether a parameter was correctly DECLARED on a list that no
  //   longer exists; touching a parameter from an event is now wrong outright.
  EVENT_AFFECTS_PARAMETER: 'event_affects_parameter',
  // `equation_defines_parameter` — an equation's left-hand side names a
  //   PARAMETER: bare, indexed, inside a `faq`, or through a scoped reference
  //   into a subsystem (esm-spec §6.3.1). An equation defines unknowns only.
  EQUATION_DEFINES_PARAMETER: 'equation_defines_parameter',
  // `unbound_index_symbol` — a string subscript of an `index` on an equation's
  //   left-hand side names no declared variable or metaparameter and no `faq`
  //   binds it (esm-spec §6.3.1).
  UNBOUND_INDEX_SYMBOL: 'unbound_index_symbol',
  EVENT_VAR_UNDECLARED: 'event_var_undeclared',
  FACTOR_WITH_EXPRESSION_TRANSFORM: 'factor_with_expression_transform',
  IC_IN_REACTION_SYSTEM: 'ic_in_reaction_system',
  INVALID_STOICHIOMETRY: 'invalid_stoichiometry',
  INVALID_TEMPORAL_DURATION: 'invalid_temporal_duration',
  NULL_REACTION: 'null_reaction',
  // ---- subsystem-ref resolution (§4.7) ----
  // The canonical, cross-binding names, pinned by
  // `tests/invalid/expected_errors.json` (`subsystem_ref_not_found.esm`,
  // `subsystem_ref_ambiguous.esm`).
  //
  // `unresolved_subsystem_ref` — the reference does not resolve. Raised by the
  //   structural validator (which does no file I/O, so every `{ref}` reaching it
  //   is unresolved) and by the resolver when the file is genuinely missing.
  // `ambiguous_subsystem_ref` — the reference resolves to a file holding MORE
  //   than one top-level system; §4.7 requires exactly one. Only the resolver
  //   can raise this: it is the only layer that reads the referenced file.
  AMBIGUOUS_SUBSYSTEM_REF: 'ambiguous_subsystem_ref',
  // `data_source_undefined` — a parameter's `update.source` names no entry in
  //   the document's top-level `data_sources`. From 1.0.0 a data source is not
  //   a coupling endpoint, so `update.source` is the ONLY way to name one — and
  //   being an ordinary string it is schema-valid by construction, which is
  //   what makes this reachable structural validation rather than a schema
  //   error. Replaces `undefined_data_loader_variable`, whose coupling-to-a-
  //   loader-variable shape no longer exists.
  DATA_SOURCE_UNDEFINED: 'data_source_undefined',
  // `records_per_sample_invalid` — the deprecated `from.records_per_sample` on
  //   a rule that is not `data`, or a written `records_per_sample` (the rule's
  //   own, else its source's `temporal.records_per_sample`) that disagrees
  //   with the number of records the parameter's record shape gives it
  //   (esm-spec §8.5.1).
  RECORDS_PER_SAMPLE_INVALID: 'records_per_sample_invalid',
  // `record_axis_invalid` — an index set carrying `"records": true` whose
  //   `size` (after metaparameter folding) is not 2 (esm-spec §8.5.1).
  RECORD_AXIS_INVALID: 'record_axis_invalid',
  // `record_axis_misplaced` — a data-fed parameter's record shape names a
  //   record axis anywhere but first, or its several record shapes disagree
  //   about beginning with one (esm-spec §8.5.1).
  RECORD_AXIS_MISPLACED: 'record_axis_misplaced',
  // `record_axis_time_invariant_source` — a data-fed parameter's record shape
  //   begins with a record axis and its source declares no `temporal.start`,
  //   so there is no successor record to pair (esm-spec §8.5.1).
  RECORD_AXIS_TIME_INVARIANT_SOURCE: 'record_axis_time_invariant_source',
  // `data_source_url_unresolved` — a `data_sources[*].source.url_template` (or
  //   a `mirrors` entry) cannot be resolved to a URL at load time (esm-spec
  //   §8.2.1). Raised for an unexpanded `${VAR}` — §8.2 does not expand
  //   environment variables into a source's location at all — and for a
  //   resolved path carrying a `?` or `#`. The message names the offending data
  //   source and template: the failure it replaces was an "io error at
  //   /${VAR}/x.parquet" that named neither, one step away from a source that
  //   silently delivered a consuming parameter's default.
  DATA_SOURCE_URL_UNRESOLVED: 'data_source_url_unresolved',
  // A declaration — a `variables` key, a species, or a reaction parameter —
  //   spelled with a GLOBALLY-SCOPED name: the document's independent variable
  //   (`domain.independent_variable`, default `"t"`) or the §6.4 `_var`
  //   placeholder (esm-spec §4.9.1.1). Both are in scope in every component and
  //   resolve BY NAME ahead of the declaration maps, so the declaration is
  //   unreachable and every reader silently receives the implicit symbol
  //   instead — the simulation clock in place of the declared quantity.
  RESERVED_VARIABLE_NAME: 'reserved_variable_name',
  // A key that scoped references walk — a top-level model, reaction system or
  //   coupling role, or a component's subsystem, variable, species or parameter
  //   — that contains `.` (esm-spec §4.9.1.3). A scoped reference is split on
  //   `.` and walked, so such a key cannot be reached and can collide with a
  //   path that can.
  DOTTED_DECLARATION_KEY: 'dotted_declaration_key',
  // An EMPTY key in one of the maps `dotted_declaration_key` walks (esm-spec
  //   §4.9.1.6): the empty string is not a usable scoped path segment.
  EMPTY_DECLARATION_KEY: 'empty_declaration_key',
  // `domain.independent_variable` containing `.` (esm-spec §4.9.1.5). Every
  //   flat name of a declared variable contains a `.`, so a dotted independent
  //   variable can spell one.
  DOTTED_INDEPENDENT_VARIABLE: 'dotted_independent_variable',
  // A key that names both a top-level model and a top-level reaction system
  //   (esm-spec §4.9.1.4). The first segment of a scoped reference is looked
  //   up in either map, so the two share one namespace and such a reference
  //   would be ambiguous.
  DUPLICATE_COMPONENT_KEY: 'duplicate_component_key',
  // Inline array data as the `default` of a variable that declares no `shape`
  //   (esm-spec §6.3). Inline array data is a SHAPED variable's value, so with
  //   no shape there is nothing for the array to fill.
  ARRAY_DEFAULT_WITHOUT_SHAPE: 'array_default_without_shape',
  // `inline_array_shape_mismatch` — inline array data (a shaped variable's
  //   `default`, an inline test's override or initial-condition value) that does
  //   not match the declared `shape` after metaparameter folding: a wrong extent,
  //   rank, or a ragged array (esm-spec §6.3, §6.6.2). validate() decides it when
  //   every axis has a load-time extent.
  INLINE_ARRAY_SHAPE_MISMATCH: 'inline_array_shape_mismatch',
  // `variable_bound_shape_mismatch` — a variable's `lb` / `ub` names a variable
  //   whose declared shape is neither scalar nor the bounded variable's (esm-spec
  //   §6.3.2 rule 2). Shapes compare by index-set name, in order.
  VARIABLE_BOUND_SHAPE_MISMATCH: 'variable_bound_shape_mismatch',
  // `variable_bound_circular` — a bound names the variable it bounds, or an
  //   observed whose definition reads it, directly or through other observeds
  //   (esm-spec §6.3.2 rule 3).
  VARIABLE_BOUND_CIRCULAR: 'variable_bound_circular',
  // `variable_bounds_inverted` — both bounds are numbers and `lb > ub` (esm-spec
  //   §6.3.2 rule 4). Pinned at the variable: the fault is in the pair.
  VARIABLE_BOUNDS_INVERTED: 'variable_bounds_inverted',
  UNDEFINED_PARAMETER: 'undefined_parameter',
  UNDEFINED_SPECIES: 'undefined_species',
  UNDEFINED_SYSTEM: 'undefined_system',
  UNDEFINED_VARIABLE: 'undefined_variable',
  // `unknown_override_key` — an inline test's `initial_conditions` or
  //   `parameter_overrides` key that matches no declared name under the esm-spec
  //   §6.6.2 override-key rules. Static, so a typo'd key is named at validation
  //   rather than only when a runtime builds the test.
  UNKNOWN_OVERRIDE_KEY: 'unknown_override_key',
  ARRAY_OVERRIDE_WITHOUT_SHAPE: 'array_override_without_shape',
  // `assertion_rank_mismatch` — an assertion whose form does not match the
  //   declared rank of the variable it names (esm-spec §6.6.5): pointwise on a
  //   shaped variable, or `coords` / `reduce` on a scalar one.
  ASSERTION_RANK_MISMATCH: 'assertion_rank_mismatch',
  // `assertion_coords_invalid` — an assertion's `coords` names a key that is not
  //   an index set of the target's shape, pins an index outside `1..size`, or
  //   leaves an axis of extent > 1 unpinned (esm-spec §6.6.5 convention 1).
  ASSERTION_COORDS_INVALID: 'assertion_coords_invalid',
  REFERENCE_MENTIONS_TIME: 'reference_mentions_time',
  UNIT_ERROR: 'unit_error',
  // A PROVABLE dimensional inconsistency (metres plus kilograms, log of a
  // dimensional quantity, an equation whose sides cannot agree).
  UNIT_INCONSISTENCY: 'unit_inconsistency',
  // A declared unit string that names no real unit ("not_a_unit"). Distinct
  // from UNIT_INCONSISTENCY: nothing was proved inconsistent — the declaration
  // is simply meaningless. Pinned by tests/invalid/unparseable_unit.esm.
  UNIT_PARSE_ERROR: 'unit_parse_error',
  // The internal UnitWarning code that validate() promotes to UNIT_PARSE_ERROR.
  // See UnitWarning.code in units.ts for the severity policy.
  UNPARSEABLE_UNIT: 'unparseable_unit',
  // A check site the current neutral-literal rule passes or skips fails once a
  // nonzero bare numeric literal is read as DIMENSIONLESS at scale 1 (esm-spec
  // §4.8.6). A WARNING at this stage (a UnitWarning code, never promoted);
  // Python `UNIT_FINDING_DIMENSIONLESS_LITERAL`.
  UNITS_DIMENSIONLESS_LITERAL_MISMATCH: 'units_dimensionless_literal_mismatch',
  UNRESOLVED_SCOPED_REF: 'unresolved_scoped_ref',
  UNRESOLVED_SUBSYSTEM_REF: 'unresolved_subsystem_ref',

  // ---- validation: load-time exception wrappers (validate.ts#loadErrorCode
  //      and the inline JSON/unexpected guards) ----
  JSON_PARSE_ERROR: 'json_parse_error',
  UNEXPECTED_ERROR: 'unexpected_error',
  SCHEMA_VALIDATION_ERROR: 'schema_validation_error',
  PARSE_ERROR: 'parse_error',
  // `removed_op` — an op or block removed from the format (`arrayop` at esm
  //   0.8.0; `fn`, `table_lookup`, `skolem`, `rank`, `intersect_polygon`,
  //   `polygon_intersection_area`, `argmin`, `argmax`, the `aggregate` alias of
  //   `faq` and the `function_tables` block at esm 2.0.0), rejected by name at
  //   the wire boundary (parse.ts).
  REMOVED_OP: 'removed_op',
  // `deprecated_op` — WARNING, not an error: a document spelled the deprecated
  //   `neg` (unary `-`) or `pow` (`^`), or `neg` as a `broadcast` `fn`; the wire
  //   boundary rewrote each use and warns once per document (esm-spec §4.2
  //   "Deprecated ops", parse.ts `rewriteDeprecatedOps`).
  DEPRECATED_OP: 'deprecated_op',
  // `deprecated_system_kind` — WARNING, not an error: a model declared
  //   `"system_kind": "pde"`, deprecated at esm 2.4.0 and ignored (the model is
  //   treated as its derived kind); one warning per document naming every such
  //   model (parse.ts `findDeprecatedSystemKinds`).
  DEPRECATED_SYSTEM_KIND: 'deprecated_system_kind',
  EXPRESSION_TEMPLATE_ERROR: 'expression_template_error',
  ENUM_LOWERING_ERROR: 'enum_lowering_error',
  NONFINITE_NUMBER: 'nonfinite_number',
  LOAD_ERROR: 'load_error',

  // ---- solver hints: §2.2 document-scoped solver block (solver.ts;
  //      EsmMachineryError code) ----
  SOLVER_VERSION_TOO_OLD: 'solver_version_too_old',
  CONST_UNITS_VERSION_TOO_OLD: 'const_units_version_too_old',
  // `solver_external_version_too_old` — `solver.external` in a document
  //   declaring esm < 1.3.0 (esm-spec §2.2.4).
  SOLVER_EXTERNAL_VERSION_TOO_OLD: 'solver_external_version_too_old',
  // `solver_external_unresolved` — `solver.external` carries `${` (esm-spec
  //   §2.2.6). The reference has no substitutions.
  SOLVER_EXTERNAL_UNRESOLVED: 'solver_external_unresolved',
  // `solver_time_span_version_too_old` — `solver.time_span` in a document
  //   declaring esm < 1.3.0 (esm-spec §2.2.4).
  SOLVER_TIME_SPAN_VERSION_TOO_OLD: 'solver_time_span_version_too_old',
  // `variable_bounds_version_too_old` — a model variable carries `lb` or `ub`
  //   in a file declaring esm < 2.1.0, or a bound in the expression form in a
  //   file declaring esm < 2.7.0 (esm-spec §6.3.2, version gate).
  VARIABLE_BOUNDS_VERSION_TOO_OLD: 'variable_bounds_version_too_old',
  // `special_function_version_too_old` — a `gamma`, `loggamma`, `erf` or
  //   `erfc` node in a file declaring esm < 2.6.0 (esm-spec §4.2, version gate).
  SPECIAL_FUNCTION_VERSION_TOO_OLD: 'special_function_version_too_old',
  // `solver_time_span_invalid` — `solver.time_span` is no interval: `end` not
  //   after `start`, a timestamp naming no calendar day, or an unreadable time
  //   origin (esm-spec §2.2.7).
  SOLVER_TIME_SPAN_INVALID: 'solver_time_span_invalid',
  // `timestamp_malformed` / `timestamp_no_calendar_day` / `time_origin_invalid`
  //   — the causes the §2.2.7 clock accessors (`time_origin`,
  //   `timestamp_to_seconds`; API_SPEC §5.8) report, one code each: a
  //   timestamp not in the `solver.time_span` bound form, one whose day is not
  //   in its month, and an unreadable `domain.temporal` origin. This binding
  //   does not simulate and carries no clock accessor, so it never raises them;
  //   the entries keep the vocabulary uniform across the five registries.
  TIMESTAMP_MALFORMED: 'timestamp_malformed',
  TIMESTAMP_NO_CALENDAR_DAY: 'timestamp_no_calendar_day',
  TIME_ORIGIN_INVALID: 'time_origin_invalid',

  // ---- templates: §9.6 expression-template lowering + §9.7 template-library
  //      imports (lower-expression-templates.ts, template-imports.ts;
  //      EsmMachineryError codes) ----
  OPERATOR_BINDINGS_MISMATCH: 'operator_bindings_mismatch',
  OPERATOR_INVALID_DEFINITION: 'operator_invalid_definition',
  OPERATOR_RECURSIVE_BODY: 'operator_recursive_body',
  OPERATOR_UNKNOWN_DEFINITION: 'operator_unknown_definition',
  OPERATOR_VERSION_TOO_OLD: 'operator_version_too_old',
  REWRITE_RULE_NONTERMINATING: 'rewrite_rule_nonterminating',
  // esm 2.4.0 one operator type (esm-spec §9.6.12): a call of a defined
  //   operator whose definitions in scope take none of its operand counts; a
  //   definition whose `defines` (written or inferred) is a core operator's
  //   name; a definition whose body unit disagrees with its unit expression
  //   (a structural error, or a unit warning when the body unit is
  //   undeterminable); an old field spelling read at the wire boundary
  //   (WARNING).
  OPERATOR_ARITY_MISMATCH: 'operator_arity_mismatch',
  // A loop around a call binds the name of a declared variable that the
  // definition's body spells (esm-spec §9.6.3 constraint 5).
  OPERATOR_FREE_NAME_CAPTURED: 'operator_free_name_captured',
  // A call passes a declared variable for a parameter that the definition's body
  // reads inside a loop of that name (esm-spec §9.6.3 constraint 5).
  OPERATOR_ARGUMENT_CAPTURED: 'operator_argument_captured',
  // A call or another expression is passed for a parameter that fills a scalar
  // field of the definition's body (esm-spec §9.6.3 constraint 5).
  OPERATOR_FIELD_BOUND_TO_CALL: 'operator_field_bound_to_call',
  OPERATOR_DEFINES_CORE_OP: 'operator_defines_core_op',
  DEFINITION_UNIT_MISMATCH: 'definition_unit_mismatch',
  DEPRECATED_FIELD: 'deprecated_field',
  // esm 2.5.0 (esm-spec §11.4.3): the initialization system does not balance,
  //   or its solve did not converge. Build-time codes of the simulating
  //   bindings; registered here because every registry lists the vocabulary.
  IC_SYSTEM_UNBALANCED: 'ic_system_unbalanced',
  IC_SYSTEM_UNSOLVED: 'ic_system_unsolved',
  // esm 2.5.0 (esm-spec §4.2): an `ic` whose argument is neither a variable
  //   reference nor `D` of one, refused at load.
  IC_INVALID_ARGUMENT: 'ic_invalid_argument',
  OPERATOR_BODY_EXPANSION_TOO_DEEP: 'operator_body_expansion_too_deep',
  // A SURVIVING registry body that names a variable a COUPLING rule rewrote out
  //   of the flattened equations -- a `variable_map` substitution target, or a
  //   name an `operator_compose` renaming match merged away
  //   (esm-libraries-spec §4.7.1 step 4). The body is a shadow copy of authored
  //   source that expands at the BUILD boundary, so it would expand into a name
  //   the flattened system no longer declares. Refused rather than rewritten,
  //   because rewriting authored source would diverge from the expand-at-load
  //   image (CONFORMANCE_SPEC §5.35). Raised by `flatten.ts`.
  OPERATOR_BODY_REFERENCES_COUPLING_REWRITTEN_VARIABLE:
    'operator_body_references_coupling_rewritten_variable',
  OPERATOR_CONSTRAINT_UNKNOWN_INDEX_SET: 'operator_constraint_unknown_index_set',
  METAPARAMETER_NAME_CONFLICT: 'metaparameter_name_conflict',
  METAPARAMETER_TYPE_ERROR: 'metaparameter_type_error',
  METAPARAMETER_UNBOUND: 'metaparameter_unbound',
  OPERATOR_IMPORT_CYCLE: 'operator_import_cycle',
  OPERATOR_IMPORT_INDEX_SET_CONFLICT: 'operator_import_index_set_conflict',
  OPERATOR_IMPORT_IS_COUPLING_LIBRARY: 'operator_import_is_coupling_library',
  OPERATOR_IMPORT_NAME_CONFLICT: 'operator_import_name_conflict',
  OPERATOR_IMPORT_NOT_LIBRARY: 'operator_import_not_library',
  OPERATOR_IMPORT_REBIND_UNKNOWN_NAME: 'operator_import_rebind_unknown_name',
  OPERATOR_IMPORT_RENAME_COLLISION: 'operator_import_rename_collision',
  OPERATOR_IMPORT_RENAME_INVALID: 'operator_import_rename_invalid',
  OPERATOR_IMPORT_RENAME_UNKNOWN_NAME: 'operator_import_rename_unknown_name',
  OPERATOR_IMPORT_UNKNOWN_NAME: 'operator_import_unknown_name',
  OPERATOR_IMPORT_UNRESOLVED: 'operator_import_unresolved',
  OPERATOR_IMPORT_VERSION_TOO_OLD: 'operator_import_version_too_old',
  OPERATOR_INJECT_TARGET_NOT_COMPONENT: 'operator_inject_target_not_component',
  OPERATOR_INJECT_TARGET_UNKNOWN: 'operator_inject_target_unknown',
  // Registered for cross-binding parity (the old->new alias table names it):
  //   this binding folds an injection naming the loader into
  //   `operator_inject_target_not_component`, and has no projection-pushdown
  //   desugar, so it never raises these two.
  OPERATOR_INJECT_TARGET_IS_LOADER: 'operator_inject_target_is_loader',
  OPERATOR_BODY_REFERENCES_PUSHDOWN_REWRITTEN_VARIABLE:
    'operator_body_references_pushdown_rewritten_variable',
  OPERATOR_LIBRARY_ILLEGAL_PAYLOAD: 'operator_library_illegal_payload',

  // ---- templates: makearray structural folds (also emitted from
  //      lower-expression-templates.ts during template lowering) ----
  MAKEARRAY_REGION_INVERTED: 'makearray_region_inverted',
  MAKEARRAY_REGION_OUT_OF_RANGE: 'makearray_region_out_of_range',
  // An `interval` index set with a negative integer size (esm-spec §9.7.6).
  INDEX_SET_SIZE_NEGATIVE: 'index_set_size_negative',

  // ---- subsystem refs (ref-loading.ts; EsmMachineryError codes raised
  //      while resolving `subsystem` references / library detection) ----
  SUBSYSTEM_INDEX_SET_CONFLICT: 'subsystem_index_set_conflict',
  SUBSYSTEM_INDEX_SET_RENAME_UNKNOWN_NAME: 'subsystem_index_set_rename_unknown_name',
  SUBSYSTEM_INDEX_SET_RENAME_UNSUPPORTED_MOUNT_FORM:
    'subsystem_index_set_rename_unsupported_mount_form',
  /** A §4.7 mount edge's `lift_over` (issue #865) is malformed. */
  LIFT_OVER_INVALID: 'lift_over_invalid',
  /** A §4.7 `lift_over` this binding (or this component) cannot apply. */
  LIFT_OVER_UNSUPPORTED: 'lift_over_unsupported',
  /**
   * A mount edge's `url_substitutions` key names no bare `{name}` placeholder
   * of the referenced document's `data_sources` locations (esm-spec §4.7
   * "Binding a data source's location at the mount").
   */
  URL_SUBSTITUTION_UNKNOWN_NAME: 'url_substitution_unknown_name',
  /**
   * Two mounts contribute one `data_sources` name with entries that differ
   * after `url_substitutions` and §8.2.1 resolution, and the mounting document
   * does not declare it (esm-spec §4.7 "A mounted document's data sources").
   */
  DATA_SOURCE_MERGE_CONFLICT: 'data_source_merge_conflict',
  /**
   * A §4.7 `{ ref }` mount at a form a binding does not implement. Every
   * binding mounts both top-level forms, `models.<k>` and `reaction_systems.<k>`
   * (esm-spec §4.7 "Two mount forms, one mechanism"), so this binding never
   * raises it; the code stays because the table is cross-language uniform.
   */
  MOUNT_FORM_UNSUPPORTED: 'mount_form_unsupported',
  /**
   * A declared working precision reaches a construct that cannot carry it
   * (esm-spec §4.7 "Working precision crosses a mount", §11.3.1): a mounted
   * leaf's `domain.element_type` that must be written onto a reaction system,
   * whose species and parameters have no per-variable `element_type`.
   */
  ELEMENT_TYPE_UNCARRIED: 'element_type_uncarried',
  /** An external precision choice conflicts with declarations (§11.3.3 P4). */
  PRECISION_CHOICE_CONFLICT: 'precision_choice_conflict',
  /** An unspecified variable is used as a key (§11.3.3 P8). */
  KEY_PRECISION_UNSPECIFIED: 'key_precision_unspecified',
  /**
   * A binary32 key whose build-time values binary32 cannot all represent
   * (§11.3.3 P8). TypeScript does not evaluate, so it never raises it.
   */
  KEY_PRECISION_INSUFFICIENT: 'key_precision_insufficient',
  /**
   * A definition without `match` names one of its `params` nowhere in its
   * `body` or `where`, so every binding of it is dead (esm-spec §9.6.1). A
   * validation warning, never an error.
   */
  OPERATOR_PARAM_UNREAD: 'operator_param_unread',
  /**
   * A relative tolerance below 2⁻²² for a Float32 state (esm-spec §11.3.2),
   * or for binary32 state storage chosen by an external consumer (§11.3.3 P7).
   * This binding does not integrate; the code stays because the table is
   * cross-language uniform.
   */
  TOLERANCE_BELOW_WORKING_PRECISION: 'tolerance_below_working_precision',
  SUBSYSTEM_REF_IS_COUPLING_LIBRARY: 'subsystem_ref_is_coupling_library',
  SUBSYSTEM_REF_IS_OPERATOR_LIBRARY: 'subsystem_ref_is_operator_library',

  // ---- coupling: §9.7 coupling-library imports (coupling-imports.ts;
  //      EsmMachineryError codes) ----
  COUPLING_EDGE_UNKNOWN_ROLE: 'coupling_edge_unknown_role',
  COUPLING_IMPORT_BIND_NOT_A_COMPONENT: 'coupling_import_bind_not_a_component',
  COUPLING_IMPORT_NOT_LIBRARY: 'coupling_import_not_library',
  COUPLING_IMPORT_ROLE_UNBOUND: 'coupling_import_role_unbound',
  COUPLING_IMPORT_UNKNOWN_ROLE: 'coupling_import_unknown_role',
  COUPLING_IMPORT_UNRESOLVED: 'coupling_import_unresolved',
  COUPLING_LIBRARY_ILLEGAL_PAYLOAD: 'coupling_library_illegal_payload',
  COUPLING_LIBRARY_NESTED_IMPORT: 'coupling_library_nested_import',
  COUPLING_ROLE_UNUSED: 'coupling_role_unused',

  // ---- enums: §9.3 load-time enum lowering (lower-enums.ts;
  //      EnumLoweringError codes) ----
  ENUM_OP_MALFORMED: 'enum_op_malformed',
  UNKNOWN_ENUM: 'unknown_enum',
  UNKNOWN_ENUM_SYMBOL: 'unknown_enum_symbol',
  // Two symbols of one enum map to the same integer (esm-spec §9.3).
  ENUM_DUPLICATE_VALUE: 'enum_duplicate_value',
  // `duplicate_node_id` — two or more expression nodes in one document carry
  //   the same `id` (esm-spec §4.7), reported at every such node.
  DUPLICATE_NODE_ID: 'duplicate_node_id',

  // ---- evaluation: the tree-walking evaluator (codegen.ts; raised as
  //      UnloweredOperatorError / EvaluatorError). `unlowered_operator` is the
  //      esm-spec §9.6.6 code; the rest are this runner's evaluator codes. ----
  CONST_NOT_SCALAR: 'const_not_scalar',
  ENUM_NOT_LOWERED: 'enum_not_lowered',
  INVALID_EXPRESSION: 'invalid_expression',
  UNBOUND_VARIABLE: 'unbound_variable',
  UNLOWERED_OPERATOR: 'unlowered_operator',
  UNSUPPORTED_OPERATOR: 'unsupported_operator',
  // ---- flatten: FlattenError and its subclasses (flatten.ts) ----
  CONFLICTING_DERIVATIVE: 'conflicting_derivative',
  DIMENSION_PROMOTION: 'dimension_promotion',
  FLATTEN_ERROR: 'flatten_error',
  VARIABLE_MAP_TRANSFORM_MISSING_FROM: 'variable_map_transform_missing_from',

  // ---- evaluator: an evaluable-core op with no scalar rule (codegen.ts;
  //      UnevaluableOperatorError, esm-spec §9.6.6) ----
  UNEVALUABLE_OPERATOR: 'unevaluable_operator',
} as const

/**
 * The codes esm 2.4.0 renamed (esm-spec §9.6.6, "Renamed codes"): old spelling
 * → new. This binding reports only the new code; a harness or tool matching an
 * old spelling reads it through {@link canonicalErrorCode}.
 */
export const ERROR_CODE_ALIASES: Readonly<Record<string, string>> = {
  apply_expression_template_unknown_template: 'operator_unknown_definition',
  apply_expression_template_bindings_mismatch: 'operator_bindings_mismatch',
  apply_expression_template_recursive_body: 'operator_recursive_body',
  apply_expression_template_invalid_declaration: 'operator_invalid_definition',
  apply_expression_template_version_too_old: 'operator_version_too_old',
  template_constraint_unknown_index_set: 'operator_constraint_unknown_index_set',
  template_body_expansion_too_deep: 'operator_body_expansion_too_deep',
  template_library_illegal_payload: 'operator_library_illegal_payload',
  subsystem_ref_is_template_library: 'subsystem_ref_is_operator_library',
  template_inject_target_unknown: 'operator_inject_target_unknown',
  template_inject_target_not_component: 'operator_inject_target_not_component',
  template_inject_target_is_loader: 'operator_inject_target_is_loader',
  template_body_references_coupling_rewritten_variable:
    'operator_body_references_coupling_rewritten_variable',
  template_body_references_pushdown_rewritten_variable:
    'operator_body_references_pushdown_rewritten_variable',
  template_import_unknown_name: 'operator_import_unknown_name',
  template_import_not_library: 'operator_import_not_library',
  template_import_index_set_conflict: 'operator_import_index_set_conflict',
  template_import_unresolved: 'operator_import_unresolved',
  template_import_rename_unknown_name: 'operator_import_rename_unknown_name',
  template_import_rename_invalid: 'operator_import_rename_invalid',
  template_import_rename_collision: 'operator_import_rename_collision',
  template_import_name_conflict: 'operator_import_name_conflict',
  template_import_version_too_old: 'operator_import_version_too_old',
  template_import_rebind_unknown_name: 'operator_import_rebind_unknown_name',
  template_import_cycle: 'operator_import_cycle',
  template_import_is_coupling_library: 'operator_import_is_coupling_library',
}

/**
 * The current spelling of a diagnostic code: `code` itself, or the new code an
 * old esm-2.3 spelling is an alias of (esm-spec §9.6.6).
 */
export function canonicalErrorCode(code: string): string {
  return Object.prototype.hasOwnProperty.call(ERROR_CODE_ALIASES, code)
    ? ERROR_CODE_ALIASES[code]!
    : code
}

/** A diagnostic code string from {@link ERROR_CODES}. */
export type ErrorCode = (typeof ERROR_CODES)[keyof typeof ERROR_CODES]

/**
 * Neutral base for EarthSciAST diagnostics: an `Error` carrying a stable `code`
 * string (from {@link ERROR_CODES}) and optional structured `details`. The
 * package's error classes extend it — `EsmMachineryError`, `EnumLoweringError`,
 * `FlattenError`, `UnitConversionError` and the rest —
 * so one `instanceof EsmDiagnosticError` check catches them, and `code` names
 * the specific diagnostic.
 *
 * One exception: the operator registry's arity and domain checks (an operator
 * given the wrong number of arguments, `log` of a non-positive value, division
 * by zero) throw a plain `Error` with no `code`.
 */
export class EsmDiagnosticError extends Error {
  constructor(
    public readonly code: string,
    message: string,
    public readonly details?: Record<string, unknown>,
  ) {
    super(message)
    this.name = 'EsmDiagnosticError'
  }
}
