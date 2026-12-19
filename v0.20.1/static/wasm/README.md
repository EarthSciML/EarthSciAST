# EarthSciAST in the browser and in Node

`earthsci_ast.js` is an ES module (wasm-bindgen `--target web`); every export
is documented in `earthsci_ast.d.ts`. Initialise it once before calling
anything else.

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
    // The states at the start and every macro-step boundary; for each, its
    // index sets and one array per time, column-major (first index fastest).
    const { time, index_sets, states, stats } = plan.run();
    const { shape, values } = states["Decay.u"];
    const files = plan.files();  // the plan directory: { "plan.json": ..., ... }
    plan.free();
    // A plan made elsewhere (`esm plan`), from its files' text:
    const again = esm.IntegratorPlan.fromFiles(files);
