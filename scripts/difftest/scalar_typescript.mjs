// JSON Lines adapter for the TypeScript binding's scalar evaluator.
//
// TypeScript has no simulator. A static scalar observation is the value of an
// observed unknown at the assertion time, so this adapter evaluates the
// variable's defining equation with `evaluateExpression`, binding the sample
// time, parameter defaults, the test's overrides, and other observed unknowns it
// reads. Shaped observations are refused with an error: the driver runs this
// participant in the scalar sweep only. Build the package with `npm run build`.
import path from 'node:path'
import readline from 'node:readline'
import { fileURLToPath, pathToFileURL } from 'node:url'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..')
const { evaluateExpression, loadDocument, observedDefinitions } = await import(
  pathToFileURL(path.join(root, 'pkg/earthsci-ast-ts/dist/esm/index.js')).href
)

const MODEL = 'Probe'
const bits = new DataView(new ArrayBuffer(8))

function probe(model, overrides, independent, time) {
  const definitions = observedDefinitions(model)
  const values = new Map()
  values.set(independent, time)
  const visiting = new Set()
  const bindings = { get: value }

  function evaluate(name, expr) {
    if (visiting.has(name)) throw new Error(`observed variable ${name} depends on itself`)
    visiting.add(name)
    try {
      return evaluateExpression(expr, bindings)
    } finally {
      visiting.delete(name)
    }
  }

  function value(name) {
    if (values.has(name)) return values.get(name)
    const variable = model.variables?.[name]
    if (variable === undefined) throw new Error(`unknown variable ${name}`)
    if (variable.shape?.length) {
      throw new Error(
        `variable ${name} is shaped; the TypeScript binding evaluates only scalar observations`,
      )
    }
    let result
    if (variable.type === 'parameter') {
      const literal = overrides?.[name] ?? overrides?.[`${MODEL}.${name}`] ?? variable.default
      if (literal === undefined) throw new Error(`parameter ${name} has no value`)
      result = evaluateExpression(literal, new Map())
    } else if (variable.type === 'unknown' && definitions.has(name)) {
      result = evaluate(name, definitions.get(name))
    } else {
      throw new Error(`variable ${name} has no static value`)
    }
    values.set(name, result)
    return result
  }

  return { value, evaluate }
}

function answer(line) {
  const request = JSON.parse(line)
  const document = loadDocument(request.document)
  const model = document.models?.[MODEL]
  if (model === undefined) throw new Error(`document has no ${MODEL} model`)
  const independent = document.domain?.independent_variable ?? 't'
  return request.requests.map(({ test_id: testId, assertion_idx: index }) => {
    const test = model.tests?.find((candidate) => candidate.id === testId)
    const assertion = test?.assertions?.[index - 1]
    if (assertion === undefined || index < 1) {
      throw new Error(`missing ${MODEL} assertion ${testId} at index ${index}`)
    }
    if (assertion.coords !== undefined || assertion.reduce !== undefined) {
      throw new Error('shaped observations are not evaluated by the TypeScript binding')
    }
    const { value, evaluate } = probe(model, test.parameter_overrides, independent, assertion.time)
    const result =
      assertion.variable !== undefined
        ? value(assertion.variable)
        : evaluate('', assertion.expression)
    bits.setFloat64(0, result)
    return bits.getBigUint64(0).toString()
  })
}

for await (const line of readline.createInterface({ input: process.stdin, crlfDelay: Infinity })) {
  let response
  try {
    response = { values: answer(line) }
  } catch (error) {
    response = { error: error instanceof Error ? error.message : String(error) }
  }
  process.stdout.write(`${JSON.stringify(response)}\n`)
}
