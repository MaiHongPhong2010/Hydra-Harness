/** Stage the assembled Web application for a Rust Host build. */
import { createHash } from 'node:crypto'
import { cp, lstat, mkdir, mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'

const [originArg, distArg, outputArg, ...extra] = process.argv.slice(2)
if (!originArg || !distArg || !outputArg || extra.length) {
  throw new Error('usage: node stage-rust-host-web.mjs <build-host-origin> <frontend-dist> <output-directory>')
}
const buildHost = new URL(originArg)
if (!buildHost.port || buildHost.origin !== `http://127.0.0.1:${buildHost.port}` || buildHost.href !== `${buildHost.origin}/`) {
  throw new Error('expected the IPv4 loopback origin of the Web build Host')
}
const dist = resolve(distArg)
const output = resolve(outputArg)
const existing = await lstat(output).catch(error => {
  if (error.code !== 'ENOENT') throw error
})
if (existing) throw new Error('the output directory already exists')

async function get(path, mimeType) {
  const response = await fetch(new URL(path, buildHost), { redirect: 'error', signal: AbortSignal.timeout(15_000) })
  if (!response.ok || !response.headers.get('content-type')?.toLowerCase().startsWith(mimeType)) {
    throw new Error(`unexpected response for ${path} (${response.status})`)
  }
  return response
}

const html = await (await get('/', 'text/html')).text()
const source = await readFile(join(dist, 'index.html'), 'utf8')
const assets = value => [...value.matchAll(/\b(?:src|href)="(\/assets\/[^"?#]+)"/g)].map(([, path]) => path)
const shellAssets = assets(source)
const assembledAssets = assets(html)
if (shellAssets.length === 0 || shellAssets.some(path => !assembledAssets.includes(path))) {
  throw new Error('the build Host and frontend dist do not refer to the same Web shell assets')
}
const manifests = [...html.matchAll(/<script>globalThis\["__HYDRA_BOOT__"\] = (.*?)<\/script>/gs)]
if (manifests.length !== 1) throw new Error('expected one assembled Web boot manifest')
const graph = JSON.parse(manifests[0][1])
if (!Array.isArray(graph?.entries) || graph.entries.length === 0) throw new Error('the Web boot graph is empty')
const bundles = new Map()
for (const entry of graph.entries) {
  const { id, rev, url } = entry
  if (typeof id !== 'string' || !/^@[a-z0-9_-]+\/[a-z0-9_-]+$/.test(id)
    || typeof rev !== 'string' || !/^[a-f0-9]{12}$/.test(rev)
    || url !== `/plugins/${id}/client.js?rev=${rev}` || bundles.has(id)) {
    throw new Error('invalid or duplicate Web client bundle entry')
  }
  bundles.set(id, { url, rev })
}

const staging = await mkdtemp(join(dirname(output), '.hydra-web-'))
try {
  await cp(dist, staging, { recursive: true })
  await writeFile(join(staging, 'index.html'), html)
  for (const [id, { url, rev }] of bundles) {
    const response = await get(url, 'text/javascript')
    const contents = Buffer.from(await response.arrayBuffer())
    if (createHash('sha1').update(contents).digest('hex').slice(0, 12) !== rev) {
      throw new Error(`the Web client bundle ${id} changed during staging`)
    }
    const dir = join(staging, 'plugins', id)
    await mkdir(dir, { recursive: true })
    await writeFile(join(dir, 'client.js'), contents)
  }
  await rename(staging, output)
  console.log(`Staged the Web boot manifest and ${bundles.size} client bundles`)
} catch (error) {
  await rm(staging, { recursive: true, force: true })
  throw error
}
