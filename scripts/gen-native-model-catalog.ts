/** Embed the installed model metadata in the native Host without a runtime Node dependency. */
import { mkdir, readFile, readdir, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const dist = join(root, 'packages/llm/llm-pi-ai/node_modules/@earendil-works/pi-ai/dist')
const manifest = JSON.parse(await readFile(join(dist, '../package.json'), 'utf8')) as { version: string }
const source = join(dist, 'providers/data')
const providers: Record<string, unknown> = {}
type KeyAuth = {
  name: string
  login?: (interaction: unknown) => Promise<unknown>
  resolve: (input: { ctx: { env: (name: string) => Promise<undefined> } }) => Promise<unknown>
}
const { builtinProviders } = await import(pathToFileURL(join(dist, 'providers/all.js')).href) as {
  builtinProviders: () => { id: string; name: string; auth: { apiKey?: KeyAuth } }[]
}
const { envApiKeyAuth } = await import(pathToFileURL(join(dist, 'auth/helpers.js')).href) as {
  envApiKeyAuth: (name: string, names: string[]) => KeyAuth
}
const standardKeyAuth = envApiKeyAuth('metadata', [])
const standardKeyResolver = standardKeyAuth.resolve.toString()
const standardKeyLogin = standardKeyAuth.login?.toString()
if (standardKeyLogin === undefined) throw new Error('Installed standard key auth has no login')
type Login = { label: string; methodLabel: string; message: string }
const authentication: Record<string, { kind: string; references?: string[]; login?: Login }> = {}
for (const provider of builtinProviders()) {
  if (provider.auth.apiKey?.resolve.toString() !== standardKeyResolver) continue
  const references: string[] = []
  // Only the standard env-key resolver runs; custom resolvers may read files or require network I/O.
  const unresolved = await provider.auth.apiKey.resolve({ ctx: { env: (name) => {
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) throw new Error(`Invalid credential reference for ${provider.id}`)
    references.push(name)
    return Promise.resolve(undefined)
  } } })
  if (unresolved !== undefined) throw new Error(`Unsupported default authentication for ${provider.id}`)
  const plan: { kind: string; references: string[]; login?: Login } = { kind: 'api-key', references }
  authentication[provider.id] = plan
  if (provider.auth.apiKey.login?.toString() === standardKeyLogin) {
    if ([provider.name, provider.auth.apiKey.name].some(label => typeof label !== 'string' || label.length === 0 || label.length > 512)) {
      throw new Error(`Invalid login metadata for ${provider.id}`)
    }
    plan.login = { label: provider.name,
      methodLabel: provider.auth.apiKey.name, message: `Enter ${provider.auth.apiKey.name}` }
  }
}
authentication.anthropic = { kind: 'anthropic', references: ['ANTHROPIC_AUTH_TOKEN', 'ANTHROPIC_OAUTH_TOKEN', 'ANTHROPIC_API_KEY'],
  login: { label: 'Anthropic', methodLabel: 'Anthropic API key', message: 'Enter Anthropic API key' } }
for (const name of (await readdir(source)).filter(name => name.endsWith('.json') && !name.startsWith('.')).sort()) {
  const groups = JSON.parse(await readFile(join(source, name), 'utf8')) as Record<string, Record<string, unknown>>
  const id = name.slice(0, -5)
  const models = Object.assign({}, ...Object.values(groups)) as Record<string, { id: string; api: string; provider: string }>
  for (const [key, model] of Object.entries(models)) {
    if (model.id !== key || model.provider !== id || typeof model.api !== 'string') {
      throw new Error(`Invalid installed model metadata: ${id}/${key}`)
    }
  }
  providers[id] = models
}
const target = join(root, 'apps/desktop-rust/resources/model-catalog.json')
const expected = `${JSON.stringify({ version: 1, source: `@earendil-works/pi-ai@${manifest.version}`, providers, authentication })}\n`
if (process.argv.includes('--check')) {
  if (await readFile(target, 'utf8') !== expected) {
    throw new Error('Native model catalog is stale; run pnpm run gen-native-model-catalog.')
  }
} else {
  await mkdir(join(root, 'apps/desktop-rust/resources'), { recursive: true })
  await writeFile(target, expected)
}
console.log(`Native model catalog: ${Object.keys(providers).length} providers (${manifest.version}).`)
