/** Exercise portable package publication and rejection of unsafe or private inputs. */
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { createReadStream } from 'node:fs'
import fs from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, dirname, join } from 'node:path'
import { test } from 'node:test'
import { packageNative } from '../package-native.mjs'

async function fixture(t, suffix = process.platform === 'win32' ? '.exe' : '') {
  const temporary = await fs.realpath(tmpdir())
  const root = await fs.mkdtemp(join(temporary, 'hydra-package-'))
  t.after(async () => {
    assert.equal(dirname(root), temporary)
    assert.ok(basename(root).startsWith('hydra-package-'))
    assert.equal(await fs.realpath(root), root)
    await fs.rm(root, { recursive: true })
  })
  const desktop = join(root, `hydra-desktop${suffix}`)
  const host = join(root, `hydra-harness${suffix}`)
  await fs.writeFile(desktop, 'fake built desktop', { mode: 0o755 })
  await fs.writeFile(host, 'fake built Host', { mode: 0o755 })
  const web = join(root, 'staged-web')
  const output = join(root, 'package')
  const bundle = 'export const browserPlugin = true\n'
  const rev = createHash('sha1').update(bundle).digest('hex').slice(0, 12)
  const id = '@hydraharness/harness-client-fixture'
  const graph = { entries: [{ id, rev, url: `/plugins/${id}/client.js?rev=${rev}` }] }
  await fs.mkdir(join(web, 'assets'), { recursive: true })
  await fs.mkdir(join(web, 'plugins', id), { recursive: true })
  await fs.writeFile(join(web, 'assets', 'shell.js'), 'globalThis.browserShell = true\n')
  await fs.writeFile(join(web, 'assets', 'styles.css'), 'body{color:navy}\n')
  await fs.writeFile(join(web, 'assets', 'grammar.wasm'), Buffer.from([0, 97, 115, 109]))
  await fs.writeFile(join(web, 'assets', 'font.woff2'), 'browser font')
  await fs.writeFile(join(web, 'assets', 'metadata.json'), '{"browser":true}\n')
  await fs.writeFile(join(web, 'manifest.webmanifest'), '{"name":"Hydra"}\n')
  await fs.writeFile(join(web, 'plugins', id, 'client.js'), bundle)
  const index = `<html><link href="/assets/styles.css"><script type="module" src="/assets/shell.js"></script><script>globalThis["__HYDRA_BOOT__"] = ${JSON.stringify(graph)}</script></html>`
  await fs.writeFile(join(web, 'index.html'), index)
  return { root, desktop, host, web, output, id, graph, index, suffix }
}

async function leftovers(root) {
  return (await fs.readdir(root)).filter(name => name.startsWith('.hydra-native-') || name.endsWith('.hydra-native-lock'))
}

async function pickerFixture(f) {
  const directoryPicker = {}
  for (const kind of ['native', 'browse']) {
    const id = `@hydraharness/harness-client-ui-directory-picker-${kind}`
    const contents = `export const pickerKind = ${JSON.stringify(kind)}\n`
    const rev = createHash('sha1').update(contents).digest('hex').slice(0, 12)
    directoryPicker[kind] = { id, rev, url: `/plugins/${id}/client.js?rev=${rev}` }
    await fs.mkdir(join(f.web, 'plugins', id), { recursive: true })
    await fs.writeFile(join(f.web, 'plugins', id, 'client.js'), contents)
  }
  f.graph.entries.push(directoryPicker.native)
  const html = f.index.replace(/globalThis\["__HYDRA_BOOT__"\] = .*?<\/script>/s,
    `globalThis["__HYDRA_BOOT__"] = ${JSON.stringify(f.graph)}</script>`)
  await fs.writeFile(join(f.web, 'index.html'), html)
  const metadata = { formatVersion: 1, directoryPicker }
  await fs.writeFile(join(f.web, 'native-surfaces.json'), JSON.stringify(metadata))
  return { metadata, html }
}

test('preserves both validated picker bundles while mounting one and retaining the five-member package layout', async t => {
  const f = await fixture(t)
  const { metadata, html } = await pickerFixture(f)
  const result = await packageNative(f.desktop, f.host, f.web, f.output)
  assert.equal(result.clientBundles, 3)
  assert.deepEqual((await fs.readdir(f.output)).sort(), [basename(f.desktop), basename(f.host), 'hydra-native.json', 'web-dist', 'licenses'].sort())
  const relocated = join(f.root, 'relocated')
  await fs.rename(f.output, relocated)
  assert.equal(await fs.readFile(join(relocated, 'web-dist', 'index.html'), 'utf8'), html)
  assert.deepEqual(JSON.parse(await fs.readFile(join(relocated, 'web-dist', 'native-surfaces.json'), 'utf8')), metadata)
  for (const entry of Object.values(metadata.directoryPicker)) {
    const bytes = await fs.readFile(join(relocated, 'web-dist', 'plugins', entry.id, 'client.js'))
    assert.equal(createHash('sha1').update(bytes).digest('hex').slice(0, 12), entry.rev)
  }
})

test('rejects missing, malformed, stale and orphan picker metadata or alternate bytes before publication', async t => {
  const f = await fixture(t)
  const { metadata, html } = await pickerFixture(f)
  const metadataPath = join(f.web, 'native-surfaces.json')
  const alternate = join(f.web, 'plugins', metadata.directoryPicker.browse.id, 'client.js')
  const original = await fs.readFile(alternate)
  const invalid = [
    { ...metadata, formatVersion: 2 },
    { ...metadata, unknown: true },
    { ...metadata, directoryPicker: { native: metadata.directoryPicker.native } },
    { ...metadata, directoryPicker: { ...metadata.directoryPicker, browse: { ...metadata.directoryPicker.browse, rev: '../escape' } } },
    { ...metadata, directoryPicker: { ...metadata.directoryPicker, browse: { ...metadata.directoryPicker.browse, id: f.id } } },
    { ...metadata, directoryPicker: { ...metadata.directoryPicker, browse: { ...metadata.directoryPicker.browse, url: 'https://example.com/client.js' } } },
  ]
  for (const value of invalid) {
    await fs.writeFile(metadataPath, JSON.stringify(value))
    await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /native directory-picker/)
  }
  await fs.writeFile(metadataPath, JSON.stringify(metadata))
  await fs.unlink(alternate)
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /missing or changed native directory-picker/)
  await fs.writeFile(alternate, 'changed alternate bytes')
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /missing or changed native directory-picker/)
  await fs.writeFile(alternate, original)
  await fs.unlink(metadataPath)
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /expected bounded native directory-picker/)
  await fs.writeFile(metadataPath, ' '.repeat(16 * 1024 + 1))
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /expected bounded native directory-picker/)
  await fs.writeFile(metadataPath, JSON.stringify(metadata))
  f.graph.entries.push(metadata.directoryPicker.browse)
  await fs.writeFile(join(f.web, 'index.html'), html.replace(/globalThis\["__HYDRA_BOOT__"\] = .*?<\/script>/s,
    `globalThis["__HYDRA_BOOT__"] = ${JSON.stringify(f.graph)}</script>`))
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /mounts both/)
  await fs.writeFile(join(f.web, 'index.html'), f.index)
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /no mounted directory-picker/)
  await assert.rejects(fs.lstat(f.output), { code: 'ENOENT' })
  assert.deepEqual(await leftovers(f.root), [])
})

test('refuses empty and oversized alternate picker products even when their recorded revisions match', async t => {
  const f = await fixture(t)
  const { metadata } = await pickerFixture(f)
  const entry = metadata.directoryPicker.browse
  const path = join(f.web, 'plugins', entry.id, 'client.js')
  await fs.truncate(path, 0)
  for (const size of [0, 16 * 1024 * 1024 + 1]) {
    await fs.truncate(path, size)
    const hash = createHash('sha1')
    for await (const chunk of createReadStream(path)) hash.update(chunk)
    entry.rev = hash.digest('hex').slice(0, 12)
    entry.url = `/plugins/${entry.id}/client.js?rev=${entry.rev}`
    await fs.writeFile(join(f.web, 'native-surfaces.json'), JSON.stringify(metadata))
    await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /nonempty native directory-picker client bundle of at most 16 MiB/)
    assert.equal((await fs.stat(path)).size, size)
    await assert.rejects(fs.lstat(f.output), { code: 'ENOENT' })
    assert.deepEqual(await leftovers(f.root), [])
  }
})

test('packages Desktop, Host and browser assets in a relocatable Node-free layout', async t => {
  const f = await fixture(t)
  const result = await packageNative(f.desktop, f.host, f.web, f.output)
  assert.equal(result.clientBundles, 1)
  assert.deepEqual((await fs.readdir(f.output)).sort(), [basename(f.desktop), basename(f.host), 'hydra-native.json', 'web-dist', 'licenses'].sort())
  assert.deepEqual((await fs.readdir(join(f.output, 'licenses'))).sort(), ['native-image-codecs.txt', 'native-web-auth.txt', 'native-web-formatter.txt'])
  assert.deepEqual(await fs.readFile(join(f.output, 'licenses/native-web-formatter.txt')),
    await fs.readFile(new URL('../src/host_web_formatter.licenses.txt', import.meta.url)))
  assert.deepEqual(await fs.readFile(join(f.output, 'licenses/native-image-codecs.txt')),
    await fs.readFile(new URL('../licenses/native-image-codecs.txt', import.meta.url)))
  assert.deepEqual(await fs.readFile(join(f.output, 'licenses/native-web-auth.txt')),
    await fs.readFile(new URL('../licenses/native-web-auth.txt', import.meta.url)))
  assert.deepEqual(JSON.parse(await fs.readFile(join(f.output, 'hydra-native.json'), 'utf8')), {
    formatVersion: 1, desktop: basename(f.desktop), host: basename(f.host), frontend: 'web-dist',
  })
  for (const file of ['index.html', 'assets/shell.js', 'assets/styles.css', 'assets/grammar.wasm', 'assets/font.woff2', 'assets/metadata.json', 'manifest.webmanifest', `plugins/${f.id}/client.js`]) {
    assert.deepEqual(await fs.readFile(join(f.output, 'web-dist', file)), await fs.readFile(join(f.web, file)))
  }
  const moved = join(f.root, 'relocated package')
  await fs.rename(f.output, moved)
  const descriptor = JSON.parse(await fs.readFile(join(moved, 'hydra-native.json'), 'utf8'))
  assert.equal(await fs.readFile(join(moved, descriptor.desktop), 'utf8'), 'fake built desktop')
  assert.equal(await fs.readFile(join(moved, descriptor.host), 'utf8'), 'fake built Host')
  assert.equal(await fs.readFile(join(moved, descriptor.frontend, 'index.html'), 'utf8'), f.index)
  assert.deepEqual(await leftovers(f.root), [])
})

test('refuses an existing destination without changing its content', async t => {
  const f = await fixture(t)
  await fs.mkdir(f.output)
  await fs.writeFile(join(f.output, 'keep.txt'), 'existing package')
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /already exists/)
  assert.equal(await fs.readFile(join(f.output, 'keep.txt'), 'utf8'), 'existing package')
  assert.deepEqual(await leftovers(f.root), [])
})

test('rejects mismatched, empty and aliased executable inputs', async t => {
  const f = await fixture(t, '.exe')
  const unpaired = join(f.root, 'other-host.exe')
  await fs.writeFile(unpaired, 'unexpected host', { mode: 0o755 })
  await assert.rejects(packageNative(f.desktop, unpaired, f.web, f.output), /matching canonical/)
  const wrong = join(f.root, 'hydra-harness')
  await fs.writeFile(wrong, 'wrong platform', { mode: 0o755 })
  await assert.rejects(packageNative(f.desktop, wrong, f.web, f.output), /matching canonical/)
  await fs.writeFile(f.host, '')
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /distinct nonempty/)
  await fs.unlink(f.host)
  await fs.link(f.desktop, f.host)
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /distinct nonempty/)
  assert.deepEqual(await leftovers(f.root), [])
})

test('rejects destinations that overlap an input tree', async t => {
  const f = await fixture(t)
  await assert.rejects(packageNative(f.desktop, f.host, f.web, join(f.web, 'package')), /must not contain/)
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.root), /must not contain/)
  assert.deepEqual(await leftovers(f.root), [])
})

test('refuses private profiles and Node runtime payloads while retaining ordinary browser JSON', async t => {
  const f = await fixture(t)
  for (const name of ['.env', '.env.local', '.credentials.yaml', 'settings.yaml', 'native-plugin-bundles.json',
    'memories.json', 'MeMoRiEs.JsOn', 'AGENTS.md', 'agents.local.md', 'CLAUDE.md', 'ClAuDe.LoCaL.Md', 'node.exe', 'addon.node']) {
    const path = join(f.web, 'assets', name)
    await fs.writeFile(path, 'must not ship')
    await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /private or Node runtime/)
    await fs.unlink(path)
  }
  for (const name of ['sessions', 'storages', 'memories', 'MeMoRiEs', 'node_modules']) {
    const path = join(f.web, name)
    await fs.mkdir(path)
    await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /private or Node runtime/)
    await fs.rmdir(path)
  }
  await packageNative(f.desktop, f.host, f.web, f.output)
  assert.deepEqual(JSON.parse(await fs.readFile(join(f.output, 'web-dist/assets/metadata.json'), 'utf8')), { browser: true })
})

test('rejects missing shell assets and changed or malformed client revisions before publishing', async t => {
  const f = await fixture(t)
  const bundle = join(f.web, 'plugins', f.id, 'client.js')
  await fs.appendFile(bundle, 'changed')
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /changed Web client bundle/)
  await fs.writeFile(join(f.web, 'index.html'), f.index.replace('/assets/shell.js', '/assets/missing.js'))
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /missing shell assets/)
  await fs.writeFile(join(f.web, 'index.html'), f.index.replace(f.graph.entries[0].rev, '../escape'))
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /invalid or duplicate/)
  assert.deepEqual(await leftovers(f.root), [])
})

test('rejects linked inputs and frontend entries without touching their targets', async t => {
  const f = await fixture(t)
  const outside = join(f.root, 'outside')
  await fs.mkdir(outside)
  await fs.writeFile(join(outside, 'private.txt'), 'outside data')
  const linked = join(f.web, 'assets', 'linked')
  await fs.symlink(outside, linked, 'junction')
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /linked entry/)
  await fs.unlink(linked)
  const linkedWeb = join(f.root, 'linked-web')
  await fs.symlink(f.web, linkedWeb, 'junction')
  await assert.rejects(packageNative(f.desktop, f.host, linkedWeb, f.output), /unlinked frontend/)
  await fs.unlink(linkedWeb)
  assert.equal(await fs.readFile(join(outside, 'private.txt'), 'utf8'), 'outside data')
})

test('cleans only its staging on copy failure and permits retry', async t => {
  const f = await fixture(t)
  t.mock.method(fs, 'copyFile', async () => { throw Object.assign(new Error('fixture disk failure'), { code: 'EIO' }) })
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /fixture disk failure/)
  t.mock.restoreAll()
  assert.deepEqual(await leftovers(f.root), [])
  assert.equal(await fs.readFile(f.desktop, 'utf8'), 'fake built desktop')
  await assert.rejects(fs.lstat(f.output), { code: 'ENOENT' })
  await packageNative(f.desktop, f.host, f.web, f.output)
  assert.deepEqual(await leftovers(f.root), [])
})

test('preserves a destination created during copying and removes only owned staging', async t => {
  const f = await fixture(t)
  const copy = fs.copyFile
  let created = false
  t.mock.method(fs, 'copyFile', async (...args) => {
    await copy(...args)
    if (!created) {
      created = true
      await fs.mkdir(f.output)
      await fs.writeFile(join(f.output, 'keep.txt'), 'racing owner')
    }
  })
  await assert.rejects(packageNative(f.desktop, f.host, f.web, f.output), /appeared during packaging/)
  t.mock.restoreAll()
  assert.equal(await fs.readFile(join(f.output, 'keep.txt'), 'utf8'), 'racing owner')
  assert.deepEqual(await leftovers(f.root), [])
})
