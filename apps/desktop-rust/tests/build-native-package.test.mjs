/** Exercise build-time orchestration with a real isolated HTTP assembly child. */
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { existsSync } from 'node:fs'
import fs from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, dirname, join } from 'node:path'
import { test } from 'node:test'
import { setTimeout as delay } from 'node:timers/promises'
import { buildNativePackage } from '../build-native-package.mjs'

test('formatter license receipt matches the LF checkout of the generated notices', async () => {
  const notices = await fs.readFile(new URL('../src/rust_host_web_formatter.licenses.txt', import.meta.url), 'utf8')
  const receipt = JSON.parse(await fs.readFile(new URL('../src/rust_host_web_formatter.manifest.json', import.meta.url), 'utf8'))
  assert.doesNotMatch(notices, /\r/)
  assert.equal(createHash('sha256').update(notices).digest('hex'), receipt.licensesSha256)
})

async function fixture(t, mode = 'success') {
  const temporary = await fs.realpath(tmpdir())
  const root = await fs.mkdtemp(join(temporary, 'hydra-build-test-'))
  t.after(async () => {
    assert.equal(dirname(root), temporary)
    assert.ok(basename(root).startsWith('hydra-build-test-'))
    assert.equal(await fs.realpath(root), root)
    await fs.rm(root, { recursive: true })
  })
  const suffix = process.platform === 'win32' ? '.exe' : ''
  const desktop = join(root, `hydra-desktop-rust${suffix}`)
  const host = join(root, `hydra-host-rust${suffix}`)
  await fs.writeFile(desktop, 'built desktop', { mode: 0o755 })
  await fs.writeFile(host, 'built Host', { mode: 0o755 })
  const frontend = join(root, 'frontend')
  await fs.mkdir(join(frontend, 'assets'), { recursive: true })
  await fs.writeFile(join(frontend, 'assets', 'shell.js'), 'export const browser = true\n')
  await fs.writeFile(join(frontend, 'index.html'), '<script type="module" src="/assets/shell.js"></script>')
  const output = join(root, 'package')
  const evidence = join(root, 'evidence.json')
  const stopped = join(root, 'stopped.json')
  const blocked = join(root, 'blocked')
  const cliEntry = join(root, 'built-cli.mjs')
  await fs.writeFile(cliEntry, `
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
const mode = ${JSON.stringify(mode)};
const evidence = ${JSON.stringify(evidence)};
const stopped = ${JSON.stringify(stopped)};
const blocked = ${JSON.stringify(blocked)};
const output = ${JSON.stringify(output)};
await fs.writeFile(evidence, JSON.stringify({
  pid:process.pid,cwd:process.cwd(),env:process.env,args:process.argv.slice(2),
  hydraEntries:await fs.readdir(process.env.HYDRA_HOME),
  agentsEntries:await fs.readdir(process.env.AGENTS_HOME)
}));
if (mode === 'fail') process.exit(23);
if (mode === 'hang') {
  await fs.writeFile(blocked, 'waiting for readiness');
  setInterval(() => {}, 1000);
}
else {
  const bundle = 'export const assembledBrowserPlugin = true\\n';
  const id = '@hydraharness/harness-test-client';
  const rev = createHash('sha1').update(bundle).digest('hex').slice(0,12);
  const graph = {entries:[{id,rev,url:'/plugins/'+id+'/client.js?rev='+rev}]};
  const html = '<script type="module" src="/assets/shell.js"></script><script>globalThis["__HYDRA_BOOT__"] = '+JSON.stringify(graph)+'</script>';
  const server = createServer((request,response) => {
    if (mode === 'fetch-hang') return void fs.writeFile(blocked, 'waiting for fetch');
    response.setHeader('Content-Type', request.url==='/'?'text/html':'text/javascript');
    response.end(request.url==='/'?html:mode==='bad-bundle'?'incorrect revision':bundle);
  });
  process.on('SIGTERM', () => server.close(async () => {
    const outputExists = await fs.lstat(output).then(()=>true,()=>false);
    await fs.writeFile(stopped,JSON.stringify({outputExists}));
    process.exit(mode==='bad-shutdown'?24:0);
  }));
  server.listen(0,'127.0.0.1',()=>console.log('hydra web: http://127.0.0.1:'+server.address().port));
}
`)
  return { root, desktop, host, frontend, output, cliEntry, evidence, stopped, blocked }
}

async function read(path) { return JSON.parse(await fs.readFile(path, 'utf8')) }

async function assertReaped(f) {
  const evidence = await read(f.evidence)
  assert.throws(() => process.kill(evidence.pid, 0), { code: 'ESRCH' })
  const owned = dirname(evidence.cwd)
  assert.ok(basename(owned).startsWith('hydra-native-build-'))
  await assert.rejects(fs.lstat(owned), { code: 'ENOENT' })
}

test('assembles normal built CLI assets in an empty private environment and reaps Node before publication', async t => {
  const f = await fixture(t)
  const secrets = {
    OPENAI_API_KEY: 'fixture-private-api-key', DEEPSEEK_API_KEY: 'fixture-other-key',
    HYDRA_HOME: 'fixture-production-profile', AGENTS_HOME: 'fixture-production-agents',
    HYDRA_AGENTS_HOME: 'fixture-production-hydra-agents', HYDRA_TELEMETRY_DISABLED: '0', CI: '0',
    HYDRA_AUTH_TOKEN: 'fixture-private-token', NODE_OPTIONS: '--conditions=fixture-secret',
  }
  for (const [key, value] of Object.entries(secrets)) {
    const previous = process.env[key]
    process.env[key] = value
    t.after(() => { if (previous === undefined) delete process.env[key]; else process.env[key] = previous })
  }
  const result = await buildNativePackage(f)
  assert.equal(result.clientBundles, 1)
  assert.deepEqual(await read(f.stopped), { outputExists: false })
  const evidence = await read(f.evidence)
  assert.deepEqual(evidence.args, ['web', '--no-open', '--host', '127.0.0.1', '--port', '0'])
  assert.deepEqual(evidence.hydraEntries, [])
  assert.deepEqual(evidence.agentsEntries, [])
  for (const [key, value] of Object.entries(secrets)) assert.notEqual(evidence.env[key], value)
  for (const key of ['OPENAI_API_KEY', 'DEEPSEEK_API_KEY', 'HYDRA_AUTH_TOKEN', 'NODE_OPTIONS']) assert.equal(evidence.env[key], undefined)
  const owned = dirname(evidence.cwd)
  assert.equal(evidence.env.HYDRA_HOME, join(owned, 'hydra'))
  assert.equal(evidence.env.HYDRA_AGENTS_HOME, join(owned, 'agents'))
  assert.equal(evidence.env.AGENTS_HOME, join(owned, 'agents'))
  assert.equal(evidence.env.HOME, join(owned, 'home'))
  assert.equal(evidence.env.USERPROFILE, join(owned, 'home'))
  assert.equal(evidence.env.HYDRA_TELEMETRY_DISABLED, '1')
  assert.equal(evidence.env.CI, '1')
  assert.deepEqual((await fs.readdir(f.output)).sort(), [basename(f.desktop), basename(f.host), 'hydra-native.json', 'web-dist', 'licenses'].sort())
  const index = await fs.readFile(join(f.output, 'web-dist', 'index.html'), 'utf8')
  assert.match(index, /__HYDRA_BOOT__/)
  assert.equal(await fs.readFile(join(f.output, 'web-dist/plugins/@hydraharness/harness-test-client/client.js'), 'utf8'), 'export const assembledBrowserPlugin = true\n')
  await assertReaped(f)
})

test('does not launch an assembly Host or overwrite an existing package', async t => {
  const f = await fixture(t)
  await fs.mkdir(f.output)
  await fs.writeFile(join(f.output, 'keep.txt'), 'existing')
  await assert.rejects(buildNativePackage(f), /already exists/)
  assert.equal(await fs.readFile(join(f.output, 'keep.txt'), 'utf8'), 'existing')
  await assert.rejects(fs.lstat(f.evidence), { code: 'ENOENT' })
})

test('reports built CLI startup failure and removes private files after reaping it', async t => {
  const f = await fixture(t, 'fail')
  await assert.rejects(buildNativePackage(f), /before readiness \(23\)/)
  await assert.rejects(fs.lstat(f.output), { code: 'ENOENT' })
  await assertReaped(f)
})

// Measure the timeout only once the intended child operation is outstanding.
async function assertBlockedTimeout(f, timeout) {
  const controller = new AbortController()
  const deadline = AbortSignal.any([controller.signal, AbortSignal.timeout(15_000)])
  const result = buildNativePackage({ ...f, signal: controller.signal })
  const trigger = async () => {
    while (!existsSync(f.blocked)) await delay(25, undefined, { signal: deadline })
    const blocked = AbortSignal.timeout(timeout)
    await once(blocked, 'abort', { signal: deadline })
    controller.abort(blocked.reason)
  }
  try {
    await Promise.all([trigger(), assert.rejects(result, { name: 'TimeoutError' })])
  } finally {
    controller.abort()
    await Promise.allSettled([result])
  }
}

test('cancels a Host that never becomes ready without publishing', async t => {
  const f = await fixture(t, 'hang')
  await assertBlockedTimeout(f, 400)
  await assert.rejects(fs.lstat(f.output), { code: 'ENOENT' })
  await assertReaped(f)
})

test('cancels blocked staging, reaps both children and removes private files', async t => {
  const f = await fixture(t, 'fetch-hang')
  await assertBlockedTimeout(f, 700)
  await assert.rejects(fs.lstat(f.output), { code: 'ENOENT' })
  await assertReaped(f)
})

test('rejects invalid assembled bundle revisions without publishing and stops the Host', async t => {
  const f = await fixture(t, 'bad-bundle')
  await assert.rejects(buildNativePackage(f), /Web staging failed/)
  await assert.rejects(fs.lstat(f.output), { code: 'ENOENT' })
  assert.deepEqual(await read(f.stopped), { outputExists: false })
  await assertReaped(f)
})

test('requires successful Host shutdown before package publication', async t => {
  const f = await fixture(t, 'bad-shutdown')
  await assert.rejects(buildNativePackage(f), /did not shut down successfully/)
  await assert.rejects(fs.lstat(f.output), { code: 'ENOENT' })
  await assertReaped(f)
})

test('refuses linked frontend roots before launching the assembly Host', async t => {
  const f = await fixture(t)
  const linked = join(f.root, 'linked-frontend')
  await fs.symlink(f.frontend, linked, 'junction')
  try {
    await assert.rejects(buildNativePackage({ ...f, frontend: linked }), /unlinked directory/)
    await assert.rejects(fs.lstat(f.evidence), { code: 'ENOENT' })
  } finally { await fs.unlink(linked) }
})
