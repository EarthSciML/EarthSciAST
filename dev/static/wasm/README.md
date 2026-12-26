# EarthSciAST in the browser and in Node

`earthsci_ast.js` is an ES module (wasm-bindgen `--target web`); every export
is documented in `earthsci_ast.d.ts`. Initialise it once before calling
anything else. The host needs WebAssembly SIMD: Chrome 91, Firefox 89, Safari
16.4, Node 16.4 or later.

Browser:

    import init, * as esm from "/ast/wasm/earthsci_ast.js";
    await init();  // fetches earthsci_ast_bg.wasm next to the module

Node (18+; `fetch` cannot read a file: URL, so pass the bytes):

    import { readFile } from "node:fs/promises";
    import init, * as esm from "./wasm/earthsci_ast.js";
    await init({ module_or_path: await readFile(new URL("./wasm/earthsci_ast_bg.wasm", import.meta.url)) });

Then, for example:

    const typ = esm.print_document(jsonText, "typst");
    const { document, diagnostics } = esm.parse_document(typ, "typst");
    const prob = esm.Problem.build(jsonText, 0, 1, "{}", "{}");
    // An array OBSERVED is only recorded when named in outputObserved.
    const sol = prob.solve(JSON.stringify({ alg: "erk", outputPoints: 60, outputObserved: ["eta"] }));
    const { shape, time, data } = sol.field("u");  // row-major [time, ...shape]
    const eta = sol.field("eta");                   // same layout
    sol.free(); prob.free();  // wasm handles are not garbage collected

EarthSciIntegrator: plan a run configuration (EarthSciIntegrator
spec/run-config.md) against a model, then run the plan. The model must be one
document with no data-fed parameters.

    const plan = esm.IntegratorPlan.plan(runConfigText, modelText);
    // With step.dt, sample the initial state and every fixed macro-step boundary.
    // Without step.dt, return only the initial and final states.
    // Each state has one array per time, column-major (first index fastest).
    const { time, index_sets, states, stats } = plan.run();
    const { shape, values } = states["Decay.u"];
    const files = plan.files();  // the plan directory: { "plan.json": ..., ... }
    plan.free();
    // A plan made elsewhere (`esm plan`), from its files' text:
    const again = esm.IntegratorPlan.fromFiles(files);
