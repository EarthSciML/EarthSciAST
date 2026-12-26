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

The 0.23.0 browser bundle omits `IntegratorPlan` while EarthSciIntegrator
requires EarthSciAST 0.22.
