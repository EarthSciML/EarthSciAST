import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import init, * as esm from "../docs/static/wasm/earthsci_ast.js";

const wasm = new URL("../docs/static/wasm/earthsci_ast_bg.wasm", import.meta.url);
await init({ module_or_path: await readFile(wasm) });

for (const name of ["Problem", "parse_document", "print_document"]) {
  assert.equal(typeof esm[name], "function", `Missing browser export: ${name}`);
}
for (const name of ["IntegratorPlan", "integratorVersion"]) {
  assert.ok(!(name in esm), `Unexpected browser export: ${name}`);
}
