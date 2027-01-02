// JSON Lines adapter: what the TypeScript binding makes of a document
// (`outcome.py`). Build the package with `npm run build` first.
import fs from 'node:fs'
import path from 'node:path'
import readline from 'node:readline'
import { fileURLToPath, pathToFileURL } from 'node:url'

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..')
const esm = await import(pathToFileURL(path.join(root, 'pkg/earthsci-ast-ts/dist/esm/index.js')).href)

async function outcome(request) {
  const answer = {}
  async function stage(name, run) {
    try {
      return await run()
    } catch (error) {
      answer[`${name}_error`] = `${error?.code ?? error?.name}: ${error?.message ?? error}`
      return null
    }
  }
  const basePath = path.dirname(request.path)
  const file = await stage('load', async () => {
    const loaded = esm.loadString(fs.readFileSync(request.path, 'utf8'), { basePath })
    await esm.resolveSubsystemRefs(loaded, basePath)
    return loaded
  })
  if (file === null) return answer
  const result = await stage('validate', () => esm.validate(file))
  if (result !== null) {
    answer.findings = (result.structural_errors ?? []).map(({ code, path, details }) => ({
      code,
      path,
      details: details ?? {},
    }))
  }
  await stage('flatten', () => esm.flatten(file))
  const saved = await stage('save', () => esm.toJsonCompact(file))
  answer.saved = saved === null ? null : JSON.parse(saved)
  return answer
}

for await (const line of readline.createInterface({ input: process.stdin, crlfDelay: Infinity })) {
  process.stdout.write(`${JSON.stringify(await outcome(JSON.parse(line)))}\n`)
}
