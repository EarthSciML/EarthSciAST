/* tslint:disable */
/* eslint-disable */

/**
 * An EarthSciIntegrator plan, held in memory.
 */
export class IntegratorPlan {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    /**
     * The plan's files: an object of their text by their paths relative to
     * the plan directory.
     */
    files(): any;
    /**
     * A plan made elsewhere: an object of its files' text by their paths
     * relative to the plan directory, as [`Self::files`] gives them.
     */
    static fromFiles(files: any): IntegratorPlan;
    /**
     * `plan.json`, parsed.
     */
    planJson(): any;
    /**
     * Plan the run configuration `run_config` (JSON text, EarthSciIntegrator
     * spec/run-config.md) against the model `model` (the `.esm` document its
     * `model` names, JSON text). `time`, when given, is a JSON `time` object
     * (`{"start": 0, "end": 3600}`, or `"duration"`) that replaces the run
     * configuration's. Throws the planner's refusal, which names its code.
     */
    static plan(run_config: string, model: string, time?: string | null): IntegratorPlan;
    /**
     * `plan.report.json`, parsed (`null` when the plan has none).
     */
    report(): any;
    /**
     * Run the plan. `states`, when given, names the states to return
     * (default every one). Returns `{ time, index_sets, states }`: for each
     * state its `shape` (index-set names; `null` for a plan made elsewhere
     * without them) and `values`, one array per output time (the start and
     * every macro-step boundary), column-major over the shape (first index
     * fastest), and `stats` (`accepted`, `rejected`, `rhs_calls`).
     */
    run(states?: string[] | null): any;
}

/**
 * A built [`crate::problem::EsmProblem`], reusable across solves.
 *
 * `Rc` rather than a bare value so a [`Solution`] can hold the problem it came
 * from: an observed's trajectory is a function of both, and making the host
 * pass the problem back in would let it pass a DIFFERENT one — silently
 * producing numbers from the wrong parameter bindings.
 */
export class Problem {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    /**
     * [`Problem::build`] naming WHICH compiler builds the right-hand side
     * (API_SPEC §5.8's closed vocabulary — `native`, `interpreter`, `xla`,
     * `mtk`, `sympy`). `undefined` is `native`, and `native` is strict.
     *
     * A separate entry point rather than a sixth argument on `build`, because
     * `build`'s five arguments are `solve`'s leading five and a host calls
     * them positionally.
     *
     * `passes` switches optimization passes for this build
     * (esm-libraries-spec §2.5.14), as text: `"fuse=off,count_fold=off"`.
     * `undefined` or empty runs every pass at its default; an unknown name is
     * refused.
     */
    static buildWith(json_str: string, t0: number, t_end: number, params_str: string, ic_str: string, compiler?: string | null, passes?: string | null): Problem;
    /**
     * Build a problem from a document. The arguments are [`solve`]'s leading
     * five, and mean the same things.
     *
     * Not a `constructor`: wasm-bindgen constructors cannot be fallible in a
     * way that reads well from JS, and building a document is the step most
     * likely to fail.
     */
    static build(json_str: string, t0: number, t_end: number, params_str: string, ic_str: string): Problem;
    /**
     * Where every rule landed, and what each optimization pass did:
     * `{ compiler, nTaped, nOracle, fusedGroups, rules: [{ rule, kind,
     * cadence, tier, reason }, …], passes: [{ name, level, backend, ran,
     * fired }, …] }`.
     *
     * The host's only window into the build, and the one that answers the
     * question `tapeReport` answers only half of: a rule that DID lower is
     * named here too, with the cadence tier that says what it costs.
     */
    compilerReport(): any;
    /**
     * The compiler that built this problem — API_SPEC §5.8's vocabulary
     * spelling, e.g. `"native"`.
     */
    compiler(): string;
    /**
     * Whether there is anything to integrate. `false` means [`Problem::solve`]
     * will refuse, and the results are read with
     * [`Problem::observed_field`].
     */
    isDynamic(): boolean;
    /**
     * Every name [`Problem::observed_field`] can answer for, sorted.
     */
    observedFieldNames(): string[];
    /**
     * One BUILD-time observed field, as `{ shape, values }` (API_SPEC §5.8).
     *
     * The handle form of [`observed_fields`]. For an observed of a document
     * that integrates, ask the [`Solution`]: a build-time field is a constant
     * and a trajectory is not.
     */
    observed_field(name: string): any;
    /**
     * Flattened parameter names.
     */
    parameterNames(): string[];
    /**
     * A NEW problem with different bindings, sharing this one's compiled
     * right-hand side and build products (§2.5.5) — the point of holding a
     * handle at all.
     *
     * Empty JSON leaves that half unchanged; `tspan_str` is `[t0, t_end]` or
     * empty. The original is untouched, so a sweep keeps one problem and
     * derives a member per point.
     */
    remake(params_str: string, ic_str: string, tspan_str: string): Problem;
    /**
     * Integrate, returning a [`Solution`] handle.
     *
     * `opts_str` and `progress` are [`solve`]'s, unchanged — including the
     * `alg` / `solver` alias and the `=== false` cancel convention.
     */
    solve(opts_str: string, progress?: Function | null): Solution;
    /**
     * Flattened state-variable names, in solver order.
     */
    stateVariableNames(): string[];
    /**
     * The integration interval, as `[t0, t_end]`.
     */
    tspan(): Float64Array;
}

/**
 * A trajectory, plus the problem that produced it.
 *
 * Holding the problem is what lets [`Solution::observed`] answer at all: an
 * observed is a pure function of `(state, params, t)`, the problem holds the
 * function and this holds the arguments.
 */
export class Solution {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    /**
     * One ARRAY variable's whole trajectory, for drawing it frame by frame:
     * `{ name: string, shape: number[], lower: number[], time: Float64Array,
     * data: Float64Array }`.
     *
     * `data` is row-major (C order) over `[time.length, ...shape]`: frame `k`
     * is `data.subarray(k * cells, (k + 1) * cells)` with `cells` the product
     * of `shape`, and within a frame the LAST axis varies fastest. The axes
     * are the variable's axes, in its declared order (`u` with shape `["x",
     * "y"]` gives `shape = [nx, ny]`, element `u[i, j]` at
     * `(i - lower[0]) * ny + (j - lower[1])`); `lower` is each axis's first
     * index, 1 for an index set counted from 1. Both are read from the
     * solution's rows (`u[i,j]`): each axis spans the smallest to the largest
     * index a row holds, which is the declared extent whenever every cell
     * has a row; a cell inside that span with no row is `NaN`. `name`
     * resolves like
     * [`Solution::get`]: a state, or an array observed the solve recorded —
     * an array observed must be named in the solve's `outputObserved` option.
     * Throws for a name that is not an array variable of this solution (read
     * a scalar with `get` or `observed`).
     */
    field(name: string): any;
    /**
     * One state variable's trajectory, by name (esm-libraries-spec §2.5.7).
     *
     * Resolves the exact flattened name, then a unique bare tail. Returns an
     * error rather than an empty array for a name it does not have, so a typo
     * is not a row of zeros.
     */
    get(name: string): Float64Array;
    /**
     * Solver provenance and step counters.
     */
    metadata(): any;
    /**
     * Several observeds in ONE pass over the output grid.
     *
     * `names_str` is a JSON array; the result is an object keyed by the names
     * that were ASKED FOR. The graph is walked once per output time however
     * many names are given, so this is materially cheaper than a loop over
     * [`Solution::observed`].
     *
     * **Tolerant, where [`Solution::observed`] is strict.** A name that is not
     * an observed variable is simply ABSENT from the result rather than an
     * error — most often because it is a STATE, which the caller already has.
     * That is what a host reading a model's authored assertions needs: it
     * knows the variable names and not which kind each is, and one state in
     * the list must not cost it the other answers. A caller that wants "this
     * specific name or an explanation" asks [`Solution::observed`].
     */
    observedMany(names_str: string): any;
    /**
     * Every observed variable this solution can report a trajectory for.
     */
    observedNames(): string[];
    /**
     * One OBSERVED variable's trajectory over the output grid.
     *
     * The reason this class holds its problem. A `Solution` carries state rows
     * only — in every binding — so before this there was no way to read back
     * an observed of a model that integrates. Name resolution is API_SPEC
     * §5.8's rule.
     */
    observed(name: string): Float64Array;
    /**
     * The SciML return code. `"Success"` means the run reached `t_end`.
     */
    retcode(): string;
    /**
     * Flattened state-variable names, parallel to the rows of the state.
     */
    stateVariableNames(): string[];
    /**
     * Output times.
     */
    time(): Float64Array;
    /**
     * The whole trajectory in [`solve`]'s object shape, so a host can move
     * between the two APIs without a second decoder.
     */
    toJSON(): any;
}

/**
 * Benchmark parsing performance (WASM version)
 */
export function benchmark_parsing(json_str: string, iterations: number): number;

/**
 * Generate component graph for ESM file (WASM version)
 */
export function component_graph(json_str: string): any;

/**
 * Compute stoichiometric matrix (WASM version)
 */
export function compute_stoichiometric_matrix(reaction_system_str: string): any;

/**
 * Report the crate and supported-schema versions. (The native performance
 * feature flags were dropped from this report: they are never enabled in a
 * wasm build, so advertising them here was misleading.)
 */
export function get_version_info(): any;

/**
 * `earthsci-ast`'s exports are in this module only if something here
 * reaches its library; this does, and states the versions linked.
 */
export function integratorVersion(): any;

/**
 * Load an ESM file from JSON string (WASM version)
 */
export function load_string(json_str: string): any;

/**
 * The files a document reaches by reference, transitively, that the host has
 * not supplied yet ([`crate::missing_refs`]).
 *
 * `doc_text` is the document at `doc_path` (its extension picks the reader:
 * `.md` Markdown, `.typ` Typst, anything else JSON). `files_json` is a JSON
 * object `{path: text}` of the files fetched so far, and `vars_json` a JSON
 * object `{NAME: value}` that `${NAME}` in a ref expands to. Paths are
 * absolute (`/esd/grids/a.esm`; a relative one is taken as rooted at `/`) or
 * `http(s)` URLs; `.` and `..` are collapsed. Returns the missing paths in
 * that form, sorted; fetch them, add them to the files and call again until
 * the list is empty, then call [`resolve_refs`]. Never throws for what the
 * document says: an error the load would report is left to `resolve_refs`.
 */
export function missing_refs(doc_text: string, doc_path: string, files_json: string, vars_json: string): string[];

/**
 * Read back every build-time observed field of a document, evaluated once.
 *
 * The counterpart to [`solve`] for a document with **no state variables**: a
 * `system_kind: "nonlinear"` file whose whole content is its observed graph has
 * nothing to integrate, `solve` refuses it with
 * [`SimulateError::NotDynamic`](crate::SimulateError::NotDynamic), and
 * `observed_field` is how such a document's results are read (API_SPEC §5.8).
 * Without this export a wasm host had no way to reach that path at all — the
 * only entry point that runs a model was `solve`, so a browser presented with a
 * state-free document could only hand it to the ODE solver and report whatever
 * the integrator said about a zero-length state vector.
 *
 * Arguments mirror [`solve`]'s leading five. `t0`/`t_end` are the problem's
 * span: nothing here integrates over it, but construction takes a span and a
 * time-dependent loader is sampled against it. `params_str` and `ic_str` are
 * the same JSON `{name: number}` maps, bound as `p` and `u0`.
 *
 * Returns `{ names: string[], fields: { [name]: { shape: number[], values:
 * number[] } } }`. `names` is [`EsmProblem::observed_field_names`] —
 * component-qualified, sorted, and the spelling that resolves however many
 * components the document has. `values` is the field in row-major (C) order,
 * and `shape` is empty for a rank-0 observed, whose `values` is then a single
 * number. Both are present for every name, so a host need not call twice.
 *
 * A document that DOES have state variables is not an error here: it simply
 * reports whatever fields its build materialized, which for an ordinary ODE
 * model is usually none. Deciding which of the two entry points a document
 * wants is the host's job, and `names.length` is not the way to do it —
 * [`crate::classification`] answers it from the document.
 */
export function observed_fields(json_str: string, t0: number, t_end: number, params_str: string, ic_str: string): any;

/**
 * Read a whole document written in `format` — `"markdown"`, `"typst"` or
 * `"json"` — without throwing on what the text says: an editor calls this on
 * every keystroke, and a text that does not read is the normal case there.
 *
 * Returns `{ document: string | null, diagnostics: Diagnostic[] }`, where
 * `document` is the document as JSON text (canonical form for Markdown and
 * Typst, the text itself for JSON) or `null` when it does not read, and
 * `Diagnostic = { severity: "error", code: string, message: string,
 * line?: number, column?: number }` (1-based). The Markdown and Typst readers
 * refuse a text as a whole and report no position; JSON does. Throws only for
 * an unknown `format`.
 */
export function parse_document(text: string, format: string): any;

/**
 * Read one expression or equation written as math under the declared names
 * (`names_json`, a JSON array of strings) and return it as canonical JSON
 * text ([`crate::parse_math`]). `format` is `"markdown"` (LaTeX) or
 * `"typst"`.
 */
export function parse_math(text: string, names_json: string, format: string): string;

/**
 * Print a whole document (JSON text) as a Markdown or Typst source document
 * ([`crate::print_document`]). `format` is `"markdown"` or `"typst"`.
 * Throws when `json` is not a JSON object.
 */
export function print_document(json: string, format: string): string;

/**
 * Print one expression or equation (JSON text) as math, with its own names
 * declared ([`crate::print_math`] under [`crate::expression_names`]).
 * `format` is `"markdown"` (LaTeX) or `"typst"`.
 */
export function print_math(expr_json: string, format: string): string;

/**
 * The document at `doc_path`, loaded with every reference read from the
 * supplied files and returned self-contained, as JSON text
 * ([`crate::resolve_refs`]): ready for [`validate`], [`solve`],
 * [`Problem::build`] and every other export that takes a document, with no
 * file access. Arguments as [`missing_refs`], plus `metaparameters_json`,
 * an optional JSON object `{NAME: integer}` binding the document's open
 * metaparameters (a grid's `NX`, say; esm-spec §9.7.6) — omit it or pass
 * `""` for the defaults. Throws the load's error (a file still missing is the
 * ordinary unresolved-ref error, naming it).
 */
export function resolve_refs(doc_text: string, doc_path: string, files_json: string, vars_json: string, metaparameters_json?: string | null): string;

/**
 * Introspect the **flattened** simulation inputs of an `.esm` file (gt-5ws).
 *
 * Runs the same `flatten` pass [`solve`] uses, then reports the exact
 * parameter and state names it will accept — already namespaced — together
 * with their defaults and units, plus the system's independent variables. Use
 * this to build a Run UI without guessing the flattened names: the keys
 * returned here are exactly the keys to pass back in `params` / `ic`.
 *
 * Returns `{ parameters: Var[], states: Var[], independentVariables: string[] }`
 * where `Var = { name: string, default: number | null, units: string | null }`.
 * A system whose `independentVariables` is not `["t"]` still has an
 * undiscretized spatial operator; discretized (array-op) PDEs report `["t"]`
 * here and run in the browser like any other file (EarthSciAST-akz).
 */
export function simulate_inputs(json_str: string): any;

/**
 * Run a simulation in the browser (WASM version, gt-5ws / spike S1).
 *
 * Flattens and solves the `.esm` file through diffsol's Faer backend, entirely
 * client-side. Pure-ODE / 0-D box models and — since the `simulate_array` wasm
 * gate was lifted (EarthSciAST-akz) — array-op and discretized-PDE
 * files both run here through the same dispatch the native backend uses.
 *
 * Arguments:
 * - `json_str`: the `.esm` file as a JSON string.
 * - `t0`, `t_end`: the integration interval.
 * - `params_str`: JSON object mapping parameter name → value (`{}` for none).
 * - `ic_str`: JSON object mapping state name → initial value (`{}` to use the
 *   model's `default`s).
 * - `opts_str`: JSON object, all fields optional —
 *   `{ "alg": "bdf"|"sdirk"|"erk", "abstol": f64, "reltol": f64,
 *      "maxiters": u32, "outputPoints": u32, "outputObserved": string[] }`.
 *   `outputObserved` names observed variables (bare or qualified) whose
 *   values the solve records at every output time; an ARRAY-valued observed
 *   is only readable (`Solution.field`, `Solution.observed`) when named here,
 *   and its cells are appended to the state rows as `name[i,j,…]`. `maxiters` caps accepted
 *   integrator steps and leaves the run uncapped when omitted. `outputPoints` samples the
 *   solution at that many evenly spaced times in `[t0, t_end]` (nice for
 *   plotting); omit it to get the solver's natural step grid. The names are
 *   the canonical SciML ones (`API_SPEC.md` §4); the pre-harmonization
 *   `solver` / `maxSteps` spellings are still accepted as aliases so an
 *   existing host keeps working.
 * - `progress`: optional observer, called as `progress(fraction, t, step)`
 *   once before the first step and then after **every** accepted step.
 *   `fraction` is the covered share of `[t0, t_end]`, clamped to `[0, 1]`.
 *   Return **`false`** to cancel the run. A cancel is NOT an error: the call
 *   resolves with the trajectory computed so far and `metadata.retcode ===
 *   "Terminated"`. Any other return value — including `undefined`, which is
 *   what a callback with no `return` gives — continues. A callback that throws
 *   is treated as a cancel.
 *
 *   It is called on every step and is **not throttled here**: the integrator
 *   has no portable clock (`Instant::now()` panics on `wasm32-unknown-unknown`),
 *   so a host that wants to rate-limit should do it in JS, where
 *   `performance.now()` works. Keep it cheap — a 0-D model can accept
 *   thousands of steps in a fraction of a second.
 *
 * Returns a JS object `{ time: number[], state: number[][],
 * stateVariableNames: string[], retcode: string, metadata: {...} }` where
 * `state[i][k]` is variable `stateVariableNames[i]` at `time[k]`, and
 * `retcode` is the SciML return code — `"Success"` means the run reached
 * `t_end`, anything else means it stopped early and the trajectory ends there.
 *
 * Named `solve`, not `simulate`: `simulate` is deleted in every binding
 * (`esm-libraries-spec.md` §2.5.1). This export builds the EsmProblem and solves
 * it in one call because a `wasm_bindgen` boundary cannot hand a host a
 * `EsmProblem` handle without a lifetime story JS has no way to honour.
 */
export function solve(json_str: string, t0: number, t_end: number, params_str: string, ic_str: string, opts_str: string, progress?: Function | null): any;

/**
 * Substitute expressions in ESM file (WASM version)
 */
export function substitute(json_str: string, bindings_str: string): string;

/**
 * Compile a document's RHS onto the vectorized tape and report which rules
 * did NOT make it — WITHOUT integrating anything.
 *
 * A rule the tape cannot compile makes [`solve`] refuse with
 * `compiler_refused_rule`, naming the first such rule. This runs the build
 * alone and names every one of them, without integrating anything.
 *
 * Returns `{ nRules, nTaped, fallbacks: [{ rule, reason }, …] }`. A non-empty
 * `fallbacks` means the model has no tape at all: `native` (the default
 * compiler) refuses it, naming the first of them, and only the `interpreter`
 * can run it. See `esm-spec.md` §9.6.10
 * for the authoring patterns that keep rules vectorizable.
 *
 * Files whose RHS is not array-compilable at all (pure scalar ODE systems)
 * report `nRules: 0` — they never build a tape and have nothing to fall back
 * from.
 */
export function tape_report(json_str: string): any;

/**
 * Serialize an ESM file to a JSON string (WASM version)
 */
export function to_json(esm_file_js: any): string;

/**
 * Validate an ESM file (WASM version)
 */
export function validate(json_str: string): any;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly __wbg_integratorplan_free: (a: number, b: number) => void;
    readonly atexit: (a: number) => number;
    readonly __wbg_problem_free: (a: number, b: number) => void;
    readonly __wbg_solution_free: (a: number, b: number) => void;
    readonly benchmark_parsing: (a: number, b: number, c: number) => [number, number, number];
    readonly component_graph: (a: number, b: number) => [number, number, number];
    readonly compute_stoichiometric_matrix: (a: number, b: number) => [number, number, number];
    readonly get_version_info: () => any;
    readonly integratorVersion: () => any;
    readonly integratorplan_files: (a: number) => [number, number, number];
    readonly integratorplan_fromFiles: (a: any) => [number, number, number];
    readonly integratorplan_plan: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number];
    readonly integratorplan_planJson: (a: number) => [number, number, number];
    readonly integratorplan_report: (a: number) => [number, number, number];
    readonly integratorplan_run: (a: number, b: number, c: number) => [number, number, number];
    readonly load_string: (a: number, b: number) => [number, number, number];
    readonly missing_refs: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number) => [number, number, number, number];
    readonly observed_fields: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number) => [number, number, number];
    readonly parse_document: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly parse_math: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number, number];
    readonly print_document: (a: number, b: number, c: number, d: number) => [number, number, number, number];
    readonly print_math: (a: number, b: number, c: number, d: number) => [number, number, number, number];
    readonly problem_build: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number) => [number, number, number];
    readonly problem_buildWith: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number, l: number) => [number, number, number];
    readonly problem_compiler: (a: number) => [number, number];
    readonly problem_compilerReport: (a: number) => [number, number, number];
    readonly problem_isDynamic: (a: number) => number;
    readonly problem_observedFieldNames: (a: number) => [number, number];
    readonly problem_observed_field: (a: number, b: number, c: number) => [number, number, number];
    readonly problem_parameterNames: (a: number) => [number, number];
    readonly problem_remake: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number, number];
    readonly problem_solve: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly problem_stateVariableNames: (a: number) => [number, number];
    readonly problem_tspan: (a: number) => [number, number];
    readonly resolve_refs: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number) => [number, number, number, number];
    readonly simulate_inputs: (a: number, b: number) => [number, number, number];
    readonly solution_field: (a: number, b: number, c: number) => [number, number, number];
    readonly solution_get: (a: number, b: number, c: number) => [number, number, number, number];
    readonly solution_metadata: (a: number) => [number, number, number];
    readonly solution_observed: (a: number, b: number, c: number) => [number, number, number, number];
    readonly solution_observedMany: (a: number, b: number, c: number) => [number, number, number];
    readonly solution_observedNames: (a: number) => [number, number];
    readonly solution_retcode: (a: number) => [number, number];
    readonly solution_stateVariableNames: (a: number) => [number, number];
    readonly solution_time: (a: number) => [number, number];
    readonly solution_toJSON: (a: number) => [number, number, number];
    readonly solve: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number) => [number, number, number];
    readonly substitute: (a: number, b: number, c: number, d: number) => [number, number, number, number];
    readonly tape_report: (a: number, b: number) => [number, number, number];
    readonly to_json: (a: any) => [number, number, number, number];
    readonly validate: (a: number, b: number) => [number, number, number];
    readonly __wbindgen_malloc: (a: number, b: number) => number;
    readonly __wbindgen_realloc: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_exn_store: (a: number) => void;
    readonly __externref_table_alloc: () => number;
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __externref_table_dealloc: (a: number) => void;
    readonly __externref_drop_slice: (a: number, b: number) => void;
    readonly __wbindgen_free: (a: number, b: number, c: number) => void;
    readonly __wbindgen_start: () => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 *
 * @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
 *
 * @returns {InitOutput}
 */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, calls `WebAssembly.instantiate` directly.
 *
 * @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
 *
 * @returns {Promise<InitOutput>}
 */
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
