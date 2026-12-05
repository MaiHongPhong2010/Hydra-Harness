// Paired Host/WebView2 acceptance with disposable loopback data and no physical input.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { createReadStream, existsSync, mkdirSync, mkdtempSync, realpathSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, isAbsolute, join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { promisify } from 'node:util'
import { observeDropSession } from './browser-native-drop-smoke.mjs'
import { networkBodyFixture } from './fixtures/browser-native-network-body-server.mjs'

async function main() {
  assert.equal(process.platform, 'win32')
  const cli = process.env.HYDRA_TEST_CLI_ENTRY, native = process.env.HYDRA_DESKTOP_RUST_BIN
  assert.ok(cli && native && isAbsolute(cli) && isAbsolute(native) && existsSync(cli) && existsSync(native),
    'Set explicit matching CLI and native executable paths')
  const scratch = process.env.HYDRA_TEST_BROWSER_NETWORK_BODY_ROOT ?? tmpdir()
  assert.ok(isAbsolute(scratch))
  mkdirSync(scratch, { recursive: true })
  const parent = realpathSync(scratch), home = mkdtempSync(join(parent, 'Hydra Network '))
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
    !/^(HYDRA_|WEBVIEW2_|NODE_OPTIONS$)|KEY|TOKEN|PASSWORD|SECRET/iu.test(name)))
  const fixture = networkBodyFixture({responseOnly:process.argv.includes('--response-only')})
  const sha = async path => { const digest = createHash('sha256'); for await (const chunk of createReadStream(path)) digest.update(chunk); return digest.digest('hex') }
  const sources = [native, cli, fileURLToPath(import.meta.url), fileURLToPath(new URL('./fixtures/browser-native-network-body-server.mjs', import.meta.url))]
  let hashes, proof
  try {
    hashes = await Promise.all(sources.map(sha))
    for (const server of [fixture.server]) { server.listen(0, '127.0.0.1'); await once(server, 'listening') }
    const base = 'http://127.0.0.1:' + fixture.server.address().port
    const { stdout, stderr } = await promisify(execFile)(process.execPath, [cli, 'desktop', '--smoke-browser-hidden'], {
      windowsHide: true, cwd: home, timeout: 240_000,
      env: { ...environment, HYDRA_DESKTOP_RUST_BIN: native, HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'),
        TEMP: home, TMP: home, TMPDIR: home, HYDRA_TELEMETRY_DISABLED: '1', WEBVIEW2_USER_DATA_FOLDER: join(home, 'sdk-profile'),
        DEEPSEEK_API_KEY: 'network-loopback-fixture', DEEPSEEK_BASE_URL: base,
        HYDRA_DESKTOP_BROWSER_FIXTURE: base + '/', HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'agent-network-body', HYDRA_DESKTOP_BROWSER_NETWORK_LIFECYCLE: 'body-receipt' },
    })
    process.stdout.write(stdout); process.stderr.write(stderr)
    assert.match(stdout, /hidden WebView2 Browser agent smoke passed/u)
    proof = fixture.check()
    proof.modelResultsReplayed = observeDropSession(home, fixture.toolResults).dropResultsReplayed
    assert.equal(proof.modelResultsReplayed, proof.modelResults)
    assert.deepEqual(await Promise.all(sources.map(sha)), hashes)
  } catch (error) {
    if (error.stdout) process.stdout.write(error.stdout)
    if (error.stderr) process.stderr.write(error.stderr)
    console.error(JSON.stringify({ event: 'native-network-body-diagnostic', ...fixture.diagnostic() }))
    if (fixture.failure) throw fixture.failure
    throw error
  } finally {
    await fixture.close()
    assert.equal(dirname(home), parent)
    await rm(home, { recursive: true, force: true, maxRetries: 25, retryDelay: 200 })
  }
  assert.equal(existsSync(home), false)
  console.log(JSON.stringify({ event: 'native-network-body-accepted', nativeSha256: hashes[0], cliEntrySha256: hashes[1],
    driverSha256: hashes[2], serverSha256: hashes[3], ...proof, privateProfileRemoved: true }))
  console.log('Windows Browser verified bounded approved body reads, source revocation, binary and oversize refusals and exact session replay. Approved bodies require one-use approval.')
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main()
