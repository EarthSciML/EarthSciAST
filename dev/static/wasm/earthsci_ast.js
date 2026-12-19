/* @ts-self-types="./earthsci_ast.d.ts" */

/**
 * An EarthSciIntegrator plan, held in memory.
 */
export class IntegratorPlan {
    static __wrap(ptr) {
        const obj = Object.create(IntegratorPlan.prototype);
        obj.__wbg_ptr = ptr;
        IntegratorPlanFinalization.register(obj, obj.__wbg_ptr, obj);
        return obj;
    }
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        IntegratorPlanFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_integratorplan_free(ptr, 0);
    }
    /**
     * The plan's files: an object of their text by their paths relative to
     * the plan directory.
     * @returns {any}
     */
    files() {
        const ret = wasm.integratorplan_files(this.__wbg_ptr);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    /**
     * A plan made elsewhere: an object of its files' text by their paths
     * relative to the plan directory, as [`Self::files`] gives them.
     * @param {any} files
     * @returns {IntegratorPlan}
     */
    static fromFiles(files) {
        const ret = wasm.integratorplan_fromFiles(files);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return IntegratorPlan.__wrap(ret[0]);
    }
    /**
     * `plan.json`, parsed.
     * @returns {any}
     */
    planJson() {
        const ret = wasm.integratorplan_planJson(this.__wbg_ptr);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    /**
     * Plan the run configuration `run_config` (JSON text, EarthSciIntegrator
     * spec/run-config.md) against the model `model` (the `.esm` document its
     * `model` names, JSON text). `time`, when given, is a JSON `time` object
     * (`{"start": 0, "end": 3600}`, or `"duration"`) that replaces the run
     * configuration's. Throws the planner's refusal, which names its code.
     * @param {string} run_config
     * @param {string} model
     * @param {string | null} [time]
     * @returns {IntegratorPlan}
     */
    static plan(run_config, model, time) {
        const ptr0 = passStringToWasm0(run_config, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ptr1 = passStringToWasm0(model, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len1 = WASM_VECTOR_LEN;
        var ptr2 = isLikeNone(time) ? 0 : passStringToWasm0(time, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len2 = WASM_VECTOR_LEN;
        const ret = wasm.integratorplan_plan(ptr0, len0, ptr1, len1, ptr2, len2);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return IntegratorPlan.__wrap(ret[0]);
    }
    /**
     * `plan.report.json`, parsed (`null` when the plan has none).
     * @returns {any}
     */
    report() {
        const ret = wasm.integratorplan_report(this.__wbg_ptr);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    /**
     * Run the plan. `states`, when given, names the states to return
     * (default every one). Returns `{ time, index_sets, states }`: for each
     * state its `shape` (index-set names; `null` for a plan made elsewhere
     * without them) and `values`, one array per output time (the start and
     * every macro-step boundary), column-major over the shape (first index
     * fastest), and `stats` (`accepted`, `rejected`, `rhs_calls`).
     * @param {string[] | null} [states]
     * @returns {any}
     */
    run(states) {
        var ptr0 = isLikeNone(states) ? 0 : passArrayJsValueToWasm0(states, wasm.__wbindgen_malloc);
        var len0 = WASM_VECTOR_LEN;
        const ret = wasm.integratorplan_run(this.__wbg_ptr, ptr0, len0);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
}
if (Symbol.dispose) IntegratorPlan.prototype[Symbol.dispose] = IntegratorPlan.prototype.free;

/**
 * A built [`crate::problem::EsmProblem`], reusable across solves.
 *
 * `Rc` rather than a bare value so a [`Solution`] can hold the problem it came
 * from: an observed's trajectory is a function of both, and making the host
 * pass the problem back in would let it pass a DIFFERENT one — silently
 * producing numbers from the wrong parameter bindings.
 */
export class Problem {
    static __wrap(ptr) {
        const obj = Object.create(Problem.prototype);
        obj.__wbg_ptr = ptr;
        ProblemFinalization.register(obj, obj.__wbg_ptr, obj);
        return obj;
    }
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        ProblemFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_problem_free(ptr, 0);
    }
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
     * @param {string} json_str
     * @param {number} t0
     * @param {number} t_end
     * @param {string} params_str
     * @param {string} ic_str
     * @param {string | null} [compiler]
     * @param {string | null} [passes]
     * @returns {Problem}
     */
    static buildWith(json_str, t0, t_end, params_str, ic_str, compiler, passes) {
        const ptr0 = passStringToWasm0(json_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ptr1 = passStringToWasm0(params_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len1 = WASM_VECTOR_LEN;
        const ptr2 = passStringToWasm0(ic_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len2 = WASM_VECTOR_LEN;
        var ptr3 = isLikeNone(compiler) ? 0 : passStringToWasm0(compiler, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len3 = WASM_VECTOR_LEN;
        var ptr4 = isLikeNone(passes) ? 0 : passStringToWasm0(passes, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len4 = WASM_VECTOR_LEN;
        const ret = wasm.problem_buildWith(ptr0, len0, t0, t_end, ptr1, len1, ptr2, len2, ptr3, len3, ptr4, len4);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return Problem.__wrap(ret[0]);
    }
    /**
     * Build a problem from a document. The arguments are [`solve`]'s leading
     * five, and mean the same things.
     *
     * Not a `constructor`: wasm-bindgen constructors cannot be fallible in a
     * way that reads well from JS, and building a document is the step most
     * likely to fail.
     * @param {string} json_str
     * @param {number} t0
     * @param {number} t_end
     * @param {string} params_str
     * @param {string} ic_str
     * @returns {Problem}
     */
    static build(json_str, t0, t_end, params_str, ic_str) {
        const ptr0 = passStringToWasm0(json_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ptr1 = passStringToWasm0(params_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len1 = WASM_VECTOR_LEN;
        const ptr2 = passStringToWasm0(ic_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len2 = WASM_VECTOR_LEN;
        const ret = wasm.problem_build(ptr0, len0, t0, t_end, ptr1, len1, ptr2, len2);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return Problem.__wrap(ret[0]);
    }
    /**
     * Where every rule landed, and what each optimization pass did:
     * `{ compiler, nTaped, nOracle, fusedGroups, rules: [{ rule, kind,
     * cadence, tier, reason }, …], passes: [{ name, level, backend, ran,
     * fired }, …] }`.
     *
     * The host's only window into the build, and the one that answers the
     * question `tapeReport` answers only half of: a rule that DID lower is
     * named here too, with the cadence tier that says what it costs.
     * @returns {any}
     */
    compilerReport() {
        const ret = wasm.problem_compilerReport(this.__wbg_ptr);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    /**
     * The compiler that built this problem — API_SPEC §5.8's vocabulary
     * spelling, e.g. `"native"`.
     * @returns {string}
     */
    compiler() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.problem_compiler(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * Whether there is anything to integrate. `false` means [`Problem::solve`]
     * will refuse, and the results are read with
     * [`Problem::observed_field`].
     * @returns {boolean}
     */
    isDynamic() {
        const ret = wasm.problem_isDynamic(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * Every name [`Problem::observed_field`] can answer for, sorted.
     * @returns {string[]}
     */
    observedFieldNames() {
        const ret = wasm.problem_observedFieldNames(this.__wbg_ptr);
        var v1 = getArrayJsValueFromWasm0(ret[0], ret[1]);
        wasm.__wbindgen_free(ret[0], ret[1] * 4, 4);
        return v1;
    }
    /**
     * One BUILD-time observed field, as `{ shape, values }` (API_SPEC §5.8).
     *
     * The handle form of [`observed_fields`]. For an observed of a document
     * that integrates, ask the [`Solution`]: a build-time field is a constant
     * and a trajectory is not.
     * @param {string} name
     * @returns {any}
     */
    observed_field(name) {
        const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.problem_observed_field(this.__wbg_ptr, ptr0, len0);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    /**
     * Flattened parameter names.
     * @returns {string[]}
     */
    parameterNames() {
        const ret = wasm.problem_parameterNames(this.__wbg_ptr);
        var v1 = getArrayJsValueFromWasm0(ret[0], ret[1]);
        wasm.__wbindgen_free(ret[0], ret[1] * 4, 4);
        return v1;
    }
    /**
     * A NEW problem with different bindings, sharing this one's compiled
     * right-hand side and build products (§2.5.5) — the point of holding a
     * handle at all.
     *
     * Empty JSON leaves that half unchanged; `tspan_str` is `[t0, t_end]` or
     * empty. The original is untouched, so a sweep keeps one problem and
     * derives a member per point.
     * @param {string} params_str
     * @param {string} ic_str
     * @param {string} tspan_str
     * @returns {Problem}
     */
    remake(params_str, ic_str, tspan_str) {
        const ptr0 = passStringToWasm0(params_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ptr1 = passStringToWasm0(ic_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len1 = WASM_VECTOR_LEN;
        const ptr2 = passStringToWasm0(tspan_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len2 = WASM_VECTOR_LEN;
        const ret = wasm.problem_remake(this.__wbg_ptr, ptr0, len0, ptr1, len1, ptr2, len2);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return Problem.__wrap(ret[0]);
    }
    /**
     * Integrate, returning a [`Solution`] handle.
     *
     * `opts_str` and `progress` are [`solve`]'s, unchanged — including the
     * `alg` / `solver` alias and the `=== false` cancel convention.
     * @param {string} opts_str
     * @param {Function | null} [progress]
     * @returns {Solution}
     */
    solve(opts_str, progress) {
        const ptr0 = passStringToWasm0(opts_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.problem_solve(this.__wbg_ptr, ptr0, len0, isLikeNone(progress) ? 0 : addToExternrefTable0(progress));
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return Solution.__wrap(ret[0]);
    }
    /**
     * Flattened state-variable names, in solver order.
     * @returns {string[]}
     */
    stateVariableNames() {
        const ret = wasm.problem_stateVariableNames(this.__wbg_ptr);
        var v1 = getArrayJsValueFromWasm0(ret[0], ret[1]);
        wasm.__wbindgen_free(ret[0], ret[1] * 4, 4);
        return v1;
    }
    /**
     * The integration interval, as `[t0, t_end]`.
     * @returns {Float64Array}
     */
    tspan() {
        const ret = wasm.problem_tspan(this.__wbg_ptr);
        var v1 = getArrayF64FromWasm0(ret[0], ret[1]).slice();
        wasm.__wbindgen_free(ret[0], ret[1] * 8, 8);
        return v1;
    }
}
if (Symbol.dispose) Problem.prototype[Symbol.dispose] = Problem.prototype.free;

/**
 * A trajectory, plus the problem that produced it.
 *
 * Holding the problem is what lets [`Solution::observed`] answer at all: an
 * observed is a pure function of `(state, params, t)`, the problem holds the
 * function and this holds the arguments.
 */
export class Solution {
    static __wrap(ptr) {
        const obj = Object.create(Solution.prototype);
        obj.__wbg_ptr = ptr;
        SolutionFinalization.register(obj, obj.__wbg_ptr, obj);
        return obj;
    }
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        SolutionFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_solution_free(ptr, 0);
    }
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
     * @param {string} name
     * @returns {any}
     */
    field(name) {
        const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.solution_field(this.__wbg_ptr, ptr0, len0);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    /**
     * One state variable's trajectory, by name (esm-libraries-spec §2.5.7).
     *
     * Resolves the exact flattened name, then a unique bare tail. Returns an
     * error rather than an empty array for a name it does not have, so a typo
     * is not a row of zeros.
     * @param {string} name
     * @returns {Float64Array}
     */
    get(name) {
        const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.solution_get(this.__wbg_ptr, ptr0, len0);
        if (ret[3]) {
            throw takeFromExternrefTable0(ret[2]);
        }
        var v2 = getArrayF64FromWasm0(ret[0], ret[1]).slice();
        wasm.__wbindgen_free(ret[0], ret[1] * 8, 8);
        return v2;
    }
    /**
     * Solver provenance and step counters.
     * @returns {any}
     */
    metadata() {
        const ret = wasm.solution_metadata(this.__wbg_ptr);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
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
     * @param {string} names_str
     * @returns {any}
     */
    observedMany(names_str) {
        const ptr0 = passStringToWasm0(names_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.solution_observedMany(this.__wbg_ptr, ptr0, len0);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    /**
     * Every observed variable this solution can report a trajectory for.
     * @returns {string[]}
     */
    observedNames() {
        const ret = wasm.solution_observedNames(this.__wbg_ptr);
        var v1 = getArrayJsValueFromWasm0(ret[0], ret[1]);
        wasm.__wbindgen_free(ret[0], ret[1] * 4, 4);
        return v1;
    }
    /**
     * One OBSERVED variable's trajectory over the output grid.
     *
     * The reason this class holds its problem. A `Solution` carries state rows
     * only — in every binding — so before this there was no way to read back
     * an observed of a model that integrates. Name resolution is API_SPEC
     * §5.8's rule.
     * @param {string} name
     * @returns {Float64Array}
     */
    observed(name) {
        const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.solution_observed(this.__wbg_ptr, ptr0, len0);
        if (ret[3]) {
            throw takeFromExternrefTable0(ret[2]);
        }
        var v2 = getArrayF64FromWasm0(ret[0], ret[1]).slice();
        wasm.__wbindgen_free(ret[0], ret[1] * 8, 8);
        return v2;
    }
    /**
     * The SciML return code. `"Success"` means the run reached `t_end`.
     * @returns {string}
     */
    retcode() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.solution_retcode(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * Flattened state-variable names, parallel to the rows of the state.
     * @returns {string[]}
     */
    stateVariableNames() {
        const ret = wasm.solution_stateVariableNames(this.__wbg_ptr);
        var v1 = getArrayJsValueFromWasm0(ret[0], ret[1]);
        wasm.__wbindgen_free(ret[0], ret[1] * 4, 4);
        return v1;
    }
    /**
     * Output times.
     * @returns {Float64Array}
     */
    time() {
        const ret = wasm.solution_time(this.__wbg_ptr);
        var v1 = getArrayF64FromWasm0(ret[0], ret[1]).slice();
        wasm.__wbindgen_free(ret[0], ret[1] * 8, 8);
        return v1;
    }
    /**
     * The whole trajectory in [`solve`]'s object shape, so a host can move
     * between the two APIs without a second decoder.
     * @returns {any}
     */
    toJSON() {
        const ret = wasm.solution_toJSON(this.__wbg_ptr);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
}
if (Symbol.dispose) Solution.prototype[Symbol.dispose] = Solution.prototype.free;

/**
 * Benchmark parsing performance (WASM version)
 * @param {string} json_str
 * @param {number} iterations
 * @returns {number}
 */
export function benchmark_parsing(json_str, iterations) {
    const ptr0 = passStringToWasm0(json_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.benchmark_parsing(ptr0, len0, iterations);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return ret[0];
}

/**
 * Generate component graph for ESM file (WASM version)
 * @param {string} json_str
 * @returns {any}
 */
export function component_graph(json_str) {
    const ptr0 = passStringToWasm0(json_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.component_graph(ptr0, len0);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * Compute stoichiometric matrix (WASM version)
 * @param {string} reaction_system_str
 * @returns {any}
 */
export function compute_stoichiometric_matrix(reaction_system_str) {
    const ptr0 = passStringToWasm0(reaction_system_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.compute_stoichiometric_matrix(ptr0, len0);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * Report the crate and supported-schema versions. (The native performance
 * feature flags were dropped from this report: they are never enabled in a
 * wasm build, so advertising them here was misleading.)
 * @returns {any}
 */
export function get_version_info() {
    const ret = wasm.get_version_info();
    return ret;
}

/**
 * `earthsci-ast`'s exports are in this module only if something here
 * reaches its library; this does, and states the versions linked.
 * @returns {any}
 */
export function integratorVersion() {
    const ret = wasm.integratorVersion();
    return ret;
}

/**
 * Load an ESM file from JSON string (WASM version)
 * @param {string} json_str
 * @returns {any}
 */
export function load_string(json_str) {
    const ptr0 = passStringToWasm0(json_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.load_string(ptr0, len0);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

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
 * @param {string} doc_text
 * @param {string} doc_path
 * @param {string} files_json
 * @param {string} vars_json
 * @returns {string[]}
 */
export function missing_refs(doc_text, doc_path, files_json, vars_json) {
    const ptr0 = passStringToWasm0(doc_text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ptr1 = passStringToWasm0(doc_path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len1 = WASM_VECTOR_LEN;
    const ptr2 = passStringToWasm0(files_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len2 = WASM_VECTOR_LEN;
    const ptr3 = passStringToWasm0(vars_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len3 = WASM_VECTOR_LEN;
    const ret = wasm.missing_refs(ptr0, len0, ptr1, len1, ptr2, len2, ptr3, len3);
    if (ret[3]) {
        throw takeFromExternrefTable0(ret[2]);
    }
    var v5 = getArrayJsValueFromWasm0(ret[0], ret[1]);
    wasm.__wbindgen_free(ret[0], ret[1] * 4, 4);
    return v5;
}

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
 * @param {string} json_str
 * @param {number} t0
 * @param {number} t_end
 * @param {string} params_str
 * @param {string} ic_str
 * @returns {any}
 */
export function observed_fields(json_str, t0, t_end, params_str, ic_str) {
    const ptr0 = passStringToWasm0(json_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ptr1 = passStringToWasm0(params_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len1 = WASM_VECTOR_LEN;
    const ptr2 = passStringToWasm0(ic_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len2 = WASM_VECTOR_LEN;
    const ret = wasm.observed_fields(ptr0, len0, t0, t_end, ptr1, len1, ptr2, len2);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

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
 * @param {string} text
 * @param {string} format
 * @returns {any}
 */
export function parse_document(text, format) {
    const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ptr1 = passStringToWasm0(format, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len1 = WASM_VECTOR_LEN;
    const ret = wasm.parse_document(ptr0, len0, ptr1, len1);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * Read one expression or equation written as math under the declared names
 * (`names_json`, a JSON array of strings) and return it as canonical JSON
 * text ([`crate::parse_math`]). `format` is `"markdown"` (LaTeX) or
 * `"typst"`.
 * @param {string} text
 * @param {string} names_json
 * @param {string} format
 * @returns {string}
 */
export function parse_math(text, names_json, format) {
    let deferred5_0;
    let deferred5_1;
    try {
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ptr1 = passStringToWasm0(names_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len1 = WASM_VECTOR_LEN;
        const ptr2 = passStringToWasm0(format, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len2 = WASM_VECTOR_LEN;
        const ret = wasm.parse_math(ptr0, len0, ptr1, len1, ptr2, len2);
        var ptr4 = ret[0];
        var len4 = ret[1];
        if (ret[3]) {
            ptr4 = 0; len4 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred5_0 = ptr4;
        deferred5_1 = len4;
        return getStringFromWasm0(ptr4, len4);
    } finally {
        wasm.__wbindgen_free(deferred5_0, deferred5_1, 1);
    }
}

/**
 * Print a whole document (JSON text) as a Markdown or Typst source document
 * ([`crate::print_document`]). `format` is `"markdown"` or `"typst"`.
 * Throws when `json` is not a JSON object.
 * @param {string} json
 * @param {string} format
 * @returns {string}
 */
export function print_document(json, format) {
    let deferred4_0;
    let deferred4_1;
    try {
        const ptr0 = passStringToWasm0(json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ptr1 = passStringToWasm0(format, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len1 = WASM_VECTOR_LEN;
        const ret = wasm.print_document(ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
            ptr3 = 0; len3 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}

/**
 * Print one expression or equation (JSON text) as math, with its own names
 * declared ([`crate::print_math`] under [`crate::expression_names`]).
 * `format` is `"markdown"` (LaTeX) or `"typst"`.
 * @param {string} expr_json
 * @param {string} format
 * @returns {string}
 */
export function print_math(expr_json, format) {
    let deferred4_0;
    let deferred4_1;
    try {
        const ptr0 = passStringToWasm0(expr_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ptr1 = passStringToWasm0(format, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len1 = WASM_VECTOR_LEN;
        const ret = wasm.print_math(ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
            ptr3 = 0; len3 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}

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
 * @param {string} doc_text
 * @param {string} doc_path
 * @param {string} files_json
 * @param {string} vars_json
 * @param {string | null} [metaparameters_json]
 * @returns {string}
 */
export function resolve_refs(doc_text, doc_path, files_json, vars_json, metaparameters_json) {
    let deferred7_0;
    let deferred7_1;
    try {
        const ptr0 = passStringToWasm0(doc_text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ptr1 = passStringToWasm0(doc_path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len1 = WASM_VECTOR_LEN;
        const ptr2 = passStringToWasm0(files_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len2 = WASM_VECTOR_LEN;
        const ptr3 = passStringToWasm0(vars_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len3 = WASM_VECTOR_LEN;
        var ptr4 = isLikeNone(metaparameters_json) ? 0 : passStringToWasm0(metaparameters_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len4 = WASM_VECTOR_LEN;
        const ret = wasm.resolve_refs(ptr0, len0, ptr1, len1, ptr2, len2, ptr3, len3, ptr4, len4);
        var ptr6 = ret[0];
        var len6 = ret[1];
        if (ret[3]) {
            ptr6 = 0; len6 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred7_0 = ptr6;
        deferred7_1 = len6;
        return getStringFromWasm0(ptr6, len6);
    } finally {
        wasm.__wbindgen_free(deferred7_0, deferred7_1, 1);
    }
}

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
 * @param {string} json_str
 * @returns {any}
 */
export function simulate_inputs(json_str) {
    const ptr0 = passStringToWasm0(json_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.simulate_inputs(ptr0, len0);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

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
 * @param {string} json_str
 * @param {number} t0
 * @param {number} t_end
 * @param {string} params_str
 * @param {string} ic_str
 * @param {string} opts_str
 * @param {Function | null} [progress]
 * @returns {any}
 */
export function solve(json_str, t0, t_end, params_str, ic_str, opts_str, progress) {
    const ptr0 = passStringToWasm0(json_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ptr1 = passStringToWasm0(params_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len1 = WASM_VECTOR_LEN;
    const ptr2 = passStringToWasm0(ic_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len2 = WASM_VECTOR_LEN;
    const ptr3 = passStringToWasm0(opts_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len3 = WASM_VECTOR_LEN;
    const ret = wasm.solve(ptr0, len0, t0, t_end, ptr1, len1, ptr2, len2, ptr3, len3, isLikeNone(progress) ? 0 : addToExternrefTable0(progress));
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * Substitute expressions in ESM file (WASM version)
 * @param {string} json_str
 * @param {string} bindings_str
 * @returns {string}
 */
export function substitute(json_str, bindings_str) {
    let deferred4_0;
    let deferred4_1;
    try {
        const ptr0 = passStringToWasm0(json_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ptr1 = passStringToWasm0(bindings_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len1 = WASM_VECTOR_LEN;
        const ret = wasm.substitute(ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
            ptr3 = 0; len3 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}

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
 * @param {string} json_str
 * @returns {any}
 */
export function tape_report(json_str) {
    const ptr0 = passStringToWasm0(json_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.tape_report(ptr0, len0);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * Serialize an ESM file to a JSON string (WASM version)
 * @param {any} esm_file_js
 * @returns {string}
 */
export function to_json(esm_file_js) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ret = wasm.to_json(esm_file_js);
        var ptr1 = ret[0];
        var len1 = ret[1];
        if (ret[3]) {
            ptr1 = 0; len1 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred2_0 = ptr1;
        deferred2_1 = len1;
        return getStringFromWasm0(ptr1, len1);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * Validate an ESM file (WASM version)
 * @param {string} json_str
 * @returns {any}
 */
export function validate(json_str) {
    const ptr0 = passStringToWasm0(json_str, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.validate(ptr0, len0);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}
function __wbg_get_imports() {
    const import0 = {
        __proto__: null,
        __wbg_Error_67e7344beaa85059: function(arg0, arg1) {
            const ret = Error(getStringFromWasm0(arg0, arg1));
            return ret;
        },
        __wbg_Number_c54e7112a3fa7e3e: function(arg0) {
            const ret = Number(arg0);
            return ret;
        },
        __wbg_String_8564e559799eccda: function(arg0, arg1) {
            const ret = String(arg1);
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32(arg0 + 4 * 1, len1, true);
            getDataViewMemory0().setInt32(arg0 + 4 * 0, ptr1, true);
        },
        __wbg___wbindgen_bigint_get_as_i64_b482365c149396c8: function(arg0, arg1) {
            const v = arg1;
            const ret = typeof(v) === 'bigint' ? v : undefined;
            getDataViewMemory0().setBigInt64(arg0 + 8 * 1, isLikeNone(ret) ? BigInt(0) : ret, true);
            getDataViewMemory0().setInt32(arg0 + 4 * 0, !isLikeNone(ret), true);
        },
        __wbg___wbindgen_boolean_get_7a12af2b3f899c5a: function(arg0) {
            const v = arg0;
            const ret = typeof(v) === 'boolean' ? v : undefined;
            return isLikeNone(ret) ? 0xFFFFFF : ret ? 1 : 0;
        },
        __wbg___wbindgen_debug_string_0e68cf47c9cbd9b0: function(arg0, arg1) {
            const ret = debugString(arg1);
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32(arg0 + 4 * 1, len1, true);
            getDataViewMemory0().setInt32(arg0 + 4 * 0, ptr1, true);
        },
        __wbg___wbindgen_in_50072d4d6e45c193: function(arg0, arg1) {
            const ret = arg0 in arg1;
            return ret;
        },
        __wbg___wbindgen_is_bigint_60fc0336cb14f5d7: function(arg0) {
            const ret = typeof(arg0) === 'bigint';
            return ret;
        },
        __wbg___wbindgen_is_function_fcda5e3902d732fe: function(arg0) {
            const ret = typeof(arg0) === 'function';
            return ret;
        },
        __wbg___wbindgen_is_object_edb6b15aa3afe12e: function(arg0) {
            const val = arg0;
            const ret = typeof(val) === 'object' && val !== null;
            return ret;
        },
        __wbg___wbindgen_is_string_c4f7cb494a2a21f1: function(arg0) {
            const ret = typeof(arg0) === 'string';
            return ret;
        },
        __wbg___wbindgen_is_undefined_8c687d0b90d5b524: function(arg0) {
            const ret = arg0 === undefined;
            return ret;
        },
        __wbg___wbindgen_jsval_eq_9fdcd3c0a860dd3b: function(arg0, arg1) {
            const ret = arg0 === arg1;
            return ret;
        },
        __wbg___wbindgen_jsval_loose_eq_3c30021c243b64cd: function(arg0, arg1) {
            const ret = arg0 == arg1;
            return ret;
        },
        __wbg___wbindgen_number_get_1dc732b810cb937c: function(arg0, arg1) {
            const obj = arg1;
            const ret = typeof(obj) === 'number' ? obj : undefined;
            getDataViewMemory0().setFloat64(arg0 + 8 * 1, isLikeNone(ret) ? 0 : ret, true);
            getDataViewMemory0().setInt32(arg0 + 4 * 0, !isLikeNone(ret), true);
        },
        __wbg___wbindgen_string_get_92ab86bb19cbc12f: function(arg0, arg1) {
            const obj = arg1;
            const ret = typeof(obj) === 'string' ? obj : undefined;
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32(arg0 + 4 * 1, len1, true);
            getDataViewMemory0().setInt32(arg0 + 4 * 0, ptr1, true);
        },
        __wbg___wbindgen_throw_5d9e815e6fdf150f: function(arg0, arg1) {
            throw new Error(getStringFromWasm0(arg0, arg1));
        },
        __wbg_call_269c5566fbede3eb: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.call(arg1);
            return ret;
        }, arguments); },
        __wbg_call_c1ad1cb1b78e8130: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            const ret = arg0.call(arg1, arg2, arg3, arg4);
            return ret;
        }, arguments); },
        __wbg_done_cffed884d87aa22e: function(arg0) {
            const ret = arg0.done;
            return ret;
        },
        __wbg_entries_972a87586902cf87: function(arg0) {
            const ret = Object.entries(arg0);
            return ret;
        },
        __wbg_getRandomValues_436a51d0629d84e1: function() { return handleError(function (arg0, arg1) {
            globalThis.crypto.getRandomValues(getArrayU8FromWasm0(arg0, arg1));
        }, arguments); },
        __wbg_get_6cf5a4d4d8ad3c5a: function() { return handleError(function (arg0, arg1) {
            const ret = Reflect.get(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_get_b1f0ab13c737f856: function(arg0, arg1) {
            const ret = arg0[arg1 >>> 0];
            return ret;
        },
        __wbg_get_unchecked_363572bdd397d473: function(arg0, arg1) {
            const ret = arg0[arg1 >>> 0];
            return ret;
        },
        __wbg_get_with_ref_key_6412cf3094599694: function(arg0, arg1) {
            const ret = arg0[arg1];
            return ret;
        },
        __wbg_instanceof_ArrayBuffer_d4ff01f8247925ae: function(arg0) {
            let result;
            try {
                result = arg0 instanceof ArrayBuffer;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Map_1ff6a2b54c899f0d: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Map;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Uint8Array_598adc0fef426aa8: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Uint8Array;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_isArray_5674713bb7b79043: function(arg0) {
            const ret = Array.isArray(arg0);
            return ret;
        },
        __wbg_isSafeInteger_8f51c743827d1ec5: function(arg0) {
            const ret = Number.isSafeInteger(arg0);
            return ret;
        },
        __wbg_iterator_22ddeb808cf55a6f: function() {
            const ret = Symbol.iterator;
            return ret;
        },
        __wbg_length_31bdaf014f5fbde2: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_length_4e1adc0d42e23620: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_new_1da3429bc3c4541c: function(arg0) {
            const ret = new Uint8Array(arg0);
            return ret;
        },
        __wbg_new_8d36e20aa758e411: function() {
            const ret = new Map();
            return ret;
        },
        __wbg_new_bebc3f4757acf305: function() {
            const ret = new Object();
            return ret;
        },
        __wbg_new_ffa92086ea89f79c: function() {
            const ret = new Array();
            return ret;
        },
        __wbg_new_from_slice_3b4c7f1456059f80: function(arg0, arg1) {
            const ret = new Float64Array(getArrayF64FromWasm0(arg0, arg1));
            return ret;
        },
        __wbg_next_95053e306b1c3aed: function(arg0) {
            const ret = arg0.next;
            return ret;
        },
        __wbg_next_f31ecb8646d2c605: function() { return handleError(function (arg0) {
            const ret = arg0.next();
            return ret;
        }, arguments); },
        __wbg_now_d1fb6650485d7f3e: function() {
            const ret = Date.now();
            return ret;
        },
        __wbg_prototypesetcall_ae9f5e7459250748: function(arg0, arg1, arg2) {
            Uint8Array.prototype.set.call(getArrayU8FromWasm0(arg0, arg1), arg2);
        },
        __wbg_set_13d25b81ab403f5e: function(arg0, arg1, arg2) {
            arg0[arg1 >>> 0] = arg2;
        },
        __wbg_set_6be42768c690e380: function(arg0, arg1, arg2) {
            arg0[arg1] = arg2;
        },
        __wbg_set_a377297433dfea63: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = Reflect.set(arg0, arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_set_bf6dde4923b9b059: function(arg0, arg1, arg2) {
            const ret = arg0.set(arg1, arg2);
            return ret;
        },
        __wbg_value_c227f843d21da141: function(arg0) {
            const ret = arg0.value;
            return ret;
        },
        __wbindgen_generic_0000000000000001: function(arg0) {
            // Cast intrinsic for `F64 -> Externref`.
            const ret = arg0;
            return ret;
        },
        __wbindgen_generic_0000000000000002: function(arg0) {
            // Cast intrinsic for `I64 -> Externref`.
            const ret = arg0;
            return ret;
        },
        __wbindgen_generic_0000000000000003: function(arg0, arg1) {
            // Cast intrinsic for `Ref(String) -> Externref`.
            const ret = getStringFromWasm0(arg0, arg1);
            return ret;
        },
        __wbindgen_generic_0000000000000004: function(arg0) {
            // Cast intrinsic for `U64 -> Externref`.
            const ret = BigInt.asUintN(64, arg0);
            return ret;
        },
        __wbindgen_init_externref_table: function() {
            const table = wasm.__wbindgen_externrefs;
            const offset = table.grow(4);
            table.set(0, undefined);
            table.set(offset + 0, undefined);
            table.set(offset + 1, null);
            table.set(offset + 2, true);
            table.set(offset + 3, false);
        },
    };
    return {
        __proto__: null,
        "./earthsci_ast_bg.js": import0,
    };
}

const IntegratorPlanFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_integratorplan_free(ptr, 1));
const ProblemFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_problem_free(ptr, 1));
const SolutionFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_solution_free(ptr, 1));

function addToExternrefTable0(obj) {
    const idx = wasm.__externref_table_alloc();
    wasm.__wbindgen_externrefs.set(idx, obj);
    return idx;
}

function debugString(val) {
    // primitive types
    const type = typeof val;
    if (type == 'number' || type == 'boolean' || val == null) {
        return  `${val}`;
    }
    if (type == 'string') {
        return `"${val}"`;
    }
    if (type == 'symbol') {
        const description = val.description;
        if (description == null) {
            return 'Symbol';
        } else {
            return `Symbol(${description})`;
        }
    }
    if (type == 'function') {
        const name = val.name;
        if (typeof name == 'string' && name.length > 0) {
            return `Function(${name})`;
        } else {
            return 'Function';
        }
    }
    // objects
    if (Array.isArray(val)) {
        const length = val.length;
        let debug = '[';
        if (length > 0) {
            debug += debugString(val[0]);
        }
        for(let i = 1; i < length; i++) {
            debug += ', ' + debugString(val[i]);
        }
        debug += ']';
        return debug;
    }
    // Test for built-in
    const builtInMatches = /\[object ([^\]]+)\]/.exec(toString.call(val));
    let className;
    if (builtInMatches && builtInMatches.length > 1) {
        className = builtInMatches[1];
    } else {
        // Failed to match the standard '[object ClassName]'
        return toString.call(val);
    }
    if (className == 'Object') {
        // we're a user defined class or Object
        // JSON.stringify avoids problems with cycles, and is generally much
        // easier than looping through ownProperties of `val`.
        try {
            return 'Object(' + JSON.stringify(val) + ')';
        } catch (_) {
            return 'Object';
        }
    }
    // errors
    if (val instanceof Error) {
        return `${val.name}: ${val.message}\n${val.stack}`;
    }
    // TODO we could test for more things here, like `Set`s and `Map`s.
    return className;
}

function getArrayF64FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getFloat64ArrayMemory0().subarray(ptr / 8, ptr / 8 + len);
}

function getArrayJsValueFromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    const mem = getDataViewMemory0();
    const result = [];
    for (let i = ptr; i < ptr + 4 * len; i += 4) {
        result.push(wasm.__wbindgen_externrefs.get(mem.getUint32(i, true)));
    }
    wasm.__externref_drop_slice(ptr, len);
    return result;
}

function getArrayU8FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getUint8ArrayMemory0().subarray(ptr / 1, ptr / 1 + len);
}

let cachedDataViewMemory0 = null;
function getDataViewMemory0() {
    if (cachedDataViewMemory0 === null || cachedDataViewMemory0.buffer.detached === true || (cachedDataViewMemory0.buffer.detached === undefined && cachedDataViewMemory0.buffer !== wasm.memory.buffer)) {
        cachedDataViewMemory0 = new DataView(wasm.memory.buffer);
    }
    return cachedDataViewMemory0;
}

let cachedFloat64ArrayMemory0 = null;
function getFloat64ArrayMemory0() {
    if (cachedFloat64ArrayMemory0 === null || cachedFloat64ArrayMemory0.byteLength === 0) {
        cachedFloat64ArrayMemory0 = new Float64Array(wasm.memory.buffer);
    }
    return cachedFloat64ArrayMemory0;
}

function getStringFromWasm0(ptr, len) {
    return decodeText(ptr >>> 0, len);
}

let cachedUint8ArrayMemory0 = null;
function getUint8ArrayMemory0() {
    if (cachedUint8ArrayMemory0 === null || cachedUint8ArrayMemory0.byteLength === 0) {
        cachedUint8ArrayMemory0 = new Uint8Array(wasm.memory.buffer);
    }
    return cachedUint8ArrayMemory0;
}

function handleError(f, args) {
    try {
        return f.apply(this, args);
    } catch (e) {
        const idx = addToExternrefTable0(e);
        wasm.__wbindgen_exn_store(idx);
    }
}

function isLikeNone(x) {
    return x === undefined || x === null;
}

function passArrayJsValueToWasm0(array, malloc) {
    const ptr = malloc(array.length * 4, 4) >>> 0;
    for (let i = 0; i < array.length; i++) {
        const add = addToExternrefTable0(array[i]);
        getDataViewMemory0().setUint32(ptr + 4 * i, add, true);
    }
    WASM_VECTOR_LEN = array.length;
    return ptr;
}

function passStringToWasm0(arg, malloc, realloc) {
    if (realloc === undefined) {
        const buf = cachedTextEncoder.encode(arg);
        const ptr = malloc(buf.length, 1) >>> 0;
        getUint8ArrayMemory0().subarray(ptr, ptr + buf.length).set(buf);
        WASM_VECTOR_LEN = buf.length;
        return ptr;
    }

    let len = arg.length;
    let ptr = malloc(len, 1) >>> 0;

    const mem = getUint8ArrayMemory0();

    let offset = 0;

    for (; offset < len; offset++) {
        const code = arg.charCodeAt(offset);
        if (code > 0x7F) break;
        mem[ptr + offset] = code;
    }
    if (offset !== len) {
        if (offset !== 0) {
            arg = arg.slice(offset);
        }
        ptr = realloc(ptr, len, len = offset + arg.length * 3, 1) >>> 0;
        const view = getUint8ArrayMemory0().subarray(ptr + offset, ptr + len);
        const ret = cachedTextEncoder.encodeInto(arg, view);

        offset += ret.written;
        ptr = realloc(ptr, len, offset, 1) >>> 0;
    }

    WASM_VECTOR_LEN = offset;
    return ptr;
}

function takeFromExternrefTable0(idx) {
    const value = wasm.__wbindgen_externrefs.get(idx);
    wasm.__externref_table_dealloc(idx);
    return value;
}

let cachedTextDecoder = new TextDecoder('utf-8', { ignoreBOM: true, fatal: true });
cachedTextDecoder.decode();
const MAX_SAFARI_DECODE_BYTES = 2146435072;
let numBytesDecoded = 0;
function decodeText(ptr, len) {
    numBytesDecoded += len;
    if (numBytesDecoded >= MAX_SAFARI_DECODE_BYTES) {
        cachedTextDecoder = new TextDecoder('utf-8', { ignoreBOM: true, fatal: true });
        cachedTextDecoder.decode();
        numBytesDecoded = len;
    }
    return cachedTextDecoder.decode(getUint8ArrayMemory0().subarray(ptr, ptr + len));
}

const cachedTextEncoder = new TextEncoder();

if (!('encodeInto' in cachedTextEncoder)) {
    cachedTextEncoder.encodeInto = function (arg, view) {
        const buf = cachedTextEncoder.encode(arg);
        view.set(buf);
        return {
            read: arg.length,
            written: buf.length
        };
    };
}

let WASM_VECTOR_LEN = 0;

let wasmModule, wasmInstance, wasm;
function __wbg_finalize_init(instance, module) {
    wasmInstance = instance;
    wasm = instance.exports;
    wasmModule = module;
    cachedDataViewMemory0 = null;
    cachedFloat64ArrayMemory0 = null;
    cachedUint8ArrayMemory0 = null;
    wasm.__wbindgen_start();
    return wasm;
}

async function __wbg_load(module, imports) {
    if (typeof Response === 'function' && module instanceof Response) {
        if (!module.ok) {
            throw new Error(`failed to fetch Wasm: ${module.status} ${module.statusText} fetching '${module.url}'`);
        }

        if (typeof WebAssembly.instantiateStreaming === 'function') {
            try {
                return await WebAssembly.instantiateStreaming(module, imports);
            } catch (e) {
                const validResponse = expectedResponseType(module.type);

                if (validResponse && module.headers.get('Content-Type') !== 'application/wasm') {
                    console.warn("`WebAssembly.instantiateStreaming` failed because your server does not serve Wasm with `application/wasm` MIME type. Falling back to `WebAssembly.instantiate` which is slower. Original error:\n", e);

                } else { throw e; }
            }
        }

        const bytes = await module.arrayBuffer();
        return await WebAssembly.instantiate(bytes, imports);
    } else {
        const instance = await WebAssembly.instantiate(module, imports);

        if (instance instanceof WebAssembly.Instance) {
            return { instance, module };
        } else {
            return instance;
        }
    }

    function expectedResponseType(type) {
        switch (type) {
            case 'basic': case 'cors': case 'default': return true;
        }
        return false;
    }
}

function initSync(module) {
    if (wasm !== undefined) return wasm;


    if (module !== undefined) {
        if (Object.getPrototypeOf(module) === Object.prototype) {
            ({module} = module)
        } else {
            console.warn('using deprecated parameters for `initSync()`; pass a single object instead')
        }
    }

    const imports = __wbg_get_imports();
    if (!(module instanceof WebAssembly.Module)) {
        module = new WebAssembly.Module(module);
    }
    const instance = new WebAssembly.Instance(module, imports);
    return __wbg_finalize_init(instance, module);
}

async function __wbg_init(module_or_path) {
    if (wasm !== undefined) return wasm;


    if (module_or_path !== undefined) {
        if (Object.getPrototypeOf(module_or_path) === Object.prototype) {
            ({module_or_path} = module_or_path)
        } else {
            console.warn('using deprecated parameters for the initialization function; pass a single object instead')
        }
    }

    if (module_or_path === undefined) {
        module_or_path = new URL('earthsci_ast_bg.wasm', import.meta.url);
    }
    const imports = __wbg_get_imports();

    if (typeof module_or_path === 'string' || (typeof Request === 'function' && module_or_path instanceof Request) || (typeof URL === 'function' && module_or_path instanceof URL)) {
        module_or_path = fetch(module_or_path);
    }

    const { instance, module } = await __wbg_load(await module_or_path, imports);

    return __wbg_finalize_init(instance, module);
}

export { initSync, __wbg_init as default };
