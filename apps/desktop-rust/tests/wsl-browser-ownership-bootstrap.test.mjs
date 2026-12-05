// Exercise the fixture prelude with real Node filesystem/exit behavior; native WSL/WebView2 runs separately.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { access, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { promisify } from 'node:util'

const bootstrap = await readFile(new URL('../src/wsl_browser_ownership_bootstrap.js', import.meta.url), 'utf8')
const execute = promisify(execFile)
const fresh = () => '/tmp/hydra-wsl-browser-ownership-' + randomUUID()
const launch = (profile, site = 'http://127.0.0.1:45678/', token = 'a'.repeat(64), originalHome = tmpdir()) => execute(process.execPath, [
  '--input-type=module', '--eval',
  'import { join } from "node:path"; const home=' + JSON.stringify(originalHome) + ';\n'
    + bootstrap + '\nconsole.log(JSON.stringify({home:process.env.HOME,hydra:process.env.HYDRA_HOME,'
    + 'agents:process.env.HYDRA_AGENTS_HOME,temp:process.env.TMPDIR,cwd:process.cwd(),key:process.env.DEEPSEEK_API_KEY,'
    + 'base:process.env.DEEPSEEK_BASE_URL,args:process.argv.slice(2)}));',
  '--', 'fixture-entry', profile, site, 'web', '--no-open',
], {
  windowsHide: true, timeout: 10_000,
  env: { ...process.env, NODE_OPTIONS: '', HYDRA_DESKTOP_BROWSER_BRIDGE: 'stdio', HYDRA_DESKTOP_BRIDGE_TOKEN: token,
    HYDRA_HOME: originalHome, DEEPSEEK_API_KEY: 'must-be-replaced', DEEPSEEK_BASE_URL: 'https://provider.invalid' },
})

test('fixture replaces child home/provider settings and removes its actual profile on exit', { skip: process.platform === 'win32' }, async t => {
  const original = await mkdtemp(join(tmpdir(), 'hydra-wsl-original-home-'))
  t.after(() => rm(original, { recursive: true, force: true }))
  const sentinel = join(original, 'sentinel.txt')
  await writeFile(sentinel, 'Keep original home')
  const profile = fresh()
  const { stdout } = await launch(profile, undefined, undefined, original)
  assert.deepEqual(JSON.parse(stdout), {
    home: profile, hydra: profile, agents: profile + '/.agents', temp: profile, cwd: profile,
    key: 'hydra-local-fixture', base: 'http://127.0.0.1:45678', args: ['web', '--no-open'],
  })
  await assert.rejects(access(profile), { code: 'ENOENT' })
  await assert.rejects(access(join(original, '.hydra')), { code: 'ENOENT' })
  assert.equal(await readFile(sentinel, 'utf8'), 'Keep original home')
})

test('a profile collision keeps existing data and does not register deletion', { skip: process.platform === 'win32' }, async t => {
  const profile = fresh()
  await mkdir(profile, { mode: 0o700 })
  t.after(() => rm(profile, { recursive: true, force: true }))
  const sentinel = join(profile, 'sentinel.txt')
  await writeFile(sentinel, 'Keep existing profile')
  await assert.rejects(launch(profile), error => /EEXIST/u.test(error.stderr))
  assert.equal(await readFile(sentinel, 'utf8'), 'Keep existing profile')
})

test('profile deletion is limited to one generated Linux fixture directory', async () => {
  for (const profile of ['/tmp', '/', '/tmp/hydra-wsl-browser-ownership-bad', fresh() + '/../other']) {
    await assert.rejects(launch(profile), error => /Invalid disposable WSL Browser ownership profile/u.test(error.stderr))
  }
})

test('provider overrides reject external, credentialed and non-root fixture URLs before creating a profile', async () => {
  for (const site of ['https://127.0.0.1:45678/', 'http://localhost:45678/', 'http://127.0.0.2:45678/',
    'http://127.0.0.1/', 'http://127.0.0.1:0/', 'http://127.0.0.1:45678/path', 'http://127.0.0.1:45678/?query=1',
    'http://127.0.0.1:45678/#fragment', 'http://user@127.0.0.1:45678/']) {
    await assert.rejects(launch(fresh(), site), error => /IPv4 loopback fixture root/u.test(error.stderr))
  }
})

test('the isolated Host cannot start without an authenticated Browser transport', async () => {
  await assert.rejects(launch(fresh(), undefined, 'invalid'), error => /authenticated WSL Browser pipe is unavailable/u.test(error.stderr))
})
