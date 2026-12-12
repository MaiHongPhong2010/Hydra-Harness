/** Artifact-plane staging checks using normal-built canonical picker clients and a loopback assembly server. */
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { createHash } from 'node:crypto'
import fs from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { basename, dirname, join } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

const execute = promisify(execFile)
const stage = fileURLToPath(new URL('../stage-rust-host-web.mjs', import.meta.url))

async function fixture(t, kind, mode = 'success') {
  const temporary = await fs.realpath(tmpdir())
  const root = await fs.mkdtemp(join(temporary, 'hydra-surface-test-'))
  t.after(async () => {
    assert.equal(dirname(root), temporary)
    assert.ok(basename(root).startsWith('hydra-surface-test-'))
    assert.equal(await fs.realpath(root), root)
    await fs.rm(root, { recursive: true })
  })
  const products = {}
  for (const name of ['native', 'browse']) {
    // These are the same declared lib/client.js products consumed by normal packaging; no source loader runs.
    const contents = await fs.readFile(new URL(`../../../packages/client/ui-directory-picker-${name}/lib/client.js`, import.meta.url))
    const id = `@hydraharness/harness-client-ui-directory-picker-${name}`
    const rev = createHash('sha1').update(contents).digest('hex').slice(0, 12)
    products[name] = { contents, entry: { id, rev, url: `/plugins/${id}/client.js?rev=${rev}` } }
  }
  const entries = [{ ...products[kind].entry, inject: ['@hydraharness/harness-client-runtime'], immediately: true }]
  if (mode === 'both') entries.push(products[kind === 'native' ? 'browse' : 'native'].entry)
  if (mode === 'stale') entries[0].rev = '000000000000'
  if (mode === 'stale') entries[0].url = `/plugins/${entries[0].id}/client.js?rev=${entries[0].rev}`
  const html = `<script type="module" src="/assets/shell.js"></script><script>globalThis["__HYDRA_BOOT__"] = ${JSON.stringify({ rev: 'fixture-graph', entries })}</script>`
  const dist = join(root, 'dist')
  await fs.mkdir(join(dist, 'assets'), { recursive: true })
  await fs.writeFile(join(dist, 'index.html'), '<script type="module" src="/assets/shell.js"></script>')
  await fs.writeFile(join(dist, 'assets', 'shell.js'), 'export const shell = true\n')
  const requests = []
  const server = createServer((request, response) => {
    requests.push(request.url)
    if (request.url === '/') {
      response.setHeader('Content-Type', 'text/html')
      response.end(html)
    } else if (request.url === entries[0].url) {
      response.setHeader('Content-Type', 'text/javascript')
      response.end(mode === 'changed' ? 'changed served product' : products[kind].contents)
    } else {
      response.writeHead(404)
      response.end()
    }
  })
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  t.after(() => new Promise((resolve, reject) => server.close(error => error ? reject(error) : resolve())))
  const origin = `http://127.0.0.1:${server.address().port}`
  const output = join(root, 'staged')
  const run = () => execute(process.execPath, [stage, origin, dist, output], { windowsHide: true, timeout: 10_000, maxBuffer: 1024 * 1024 })
  return { root, output, products, html, entries, requests, run }
}

for (const kind of ['native', 'browse']) {
  test(`stages both pinned picker products from a ${kind}-only assembly without mounting the alternate`, async t => {
    const f = await fixture(t, kind)
    await f.run()
    assert.equal(await fs.readFile(join(f.output, 'index.html'), 'utf8'), f.html)
    assert.deepEqual(JSON.parse(await fs.readFile(join(f.output, 'native-surfaces.json'), 'utf8')), {
      formatVersion: 1, directoryPicker: Object.fromEntries(Object.entries(f.products).map(([name, product]) => [name, product.entry])),
    })
    for (const { entry, contents } of Object.values(f.products)) {
      assert.deepEqual(await fs.readFile(join(f.output, 'plugins', entry.id, 'client.js')), contents)
    }
    assert.deepEqual(f.requests, ['/', f.entries[0].url])
    assert.deepEqual((await fs.readdir(f.root)).sort(), ['dist', 'staged'])
  })
}

test('refuses a served picker revision that does not describe the normal built product', async t => {
  const f = await fixture(t, 'native', 'stale')
  await assert.rejects(f.run(), /revision differs from its canonical built product/)
  await assert.rejects(fs.lstat(f.output), { code: 'ENOENT' })
  assert.deepEqual(await fs.readdir(f.root), ['dist'])
})

test('refuses changed served picker bytes and cleans its unpublished staging directory', async t => {
  const f = await fixture(t, 'browse', 'changed')
  await assert.rejects(f.run(), /changed during staging/)
  await assert.rejects(fs.lstat(f.output), { code: 'ENOENT' })
  assert.deepEqual(await fs.readdir(f.root), ['dist'])
})

test('refuses an assembly that mounts both single-slot picker surfaces', async t => {
  const f = await fixture(t, 'native', 'both')
  await assert.rejects(f.run(), /mounts both directory-picker/)
  await assert.rejects(fs.lstat(f.output), { code: 'ENOENT' })
  assert.deepEqual(await fs.readdir(f.root), ['dist'])
})
