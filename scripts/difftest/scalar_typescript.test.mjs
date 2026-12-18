import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

test('the scalar adapter preserves an authored negative-zero literal', () => {
  const adapter = fileURLToPath(new URL('./scalar_typescript.mjs', import.meta.url))
  const input = `{
    "document": {
      "esm": "2.4.0",
      "metadata": {"name": "ScalarProbe", "description": "Division by literal negative zero"},
      "models": {"Probe": {
        "variables": {"result": {"type": "unknown", "units": "1", "description": "Quotient"}},
        "equations": [{"lhs": "result", "rhs": {"op": "/", "args": [1, -0.0]}}],
        "tests": [{
          "id": "probe",
          "time_span": {"start": 0, "end": 1},
          "assertions": [{"variable": "result", "time": 0, "expected": 0}]
        }]
      }}
    },
    "requests": [{"test_id": "probe", "assertion_idx": 1}]
  }`
  const stdout = execFileSync(process.execPath, [adapter], {
    input: `${input.replaceAll('\n', '')}\n`,
    encoding: 'utf8',
    timeout: 5000,
  })
  assert.deepEqual(JSON.parse(stdout), { values: [0xfff0000000000000n.toString()] })
})
