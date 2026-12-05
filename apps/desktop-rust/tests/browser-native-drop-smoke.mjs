// Real hidden WebView2 drop acceptance; requires explicit candidate paths.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { createReadStream, existsSync, mkdirSync, mkdtempSync, realpathSync, writeFileSync, lstatSync, readdirSync, readFileSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, isAbsolute, join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { promisify } from 'node:util'
import { zstdDecompressSync } from 'node:zlib'
import { dropFixture } from './fixtures/browser-native-drop-server.mjs'


/** Require product spool cleanup before the surrounding fixture directory can be removed. */
export function observeProductSpool(home) {
  const spool = join(home, 'browser-fixture', 'upload-spool')
  const metadata = lstatSync(spool)
  assert.ok(metadata.isDirectory() && !metadata.isSymbolicLink(), 'Product upload spool must be a regular directory')
  assert.equal(realpathSync(spool), spool, 'Product upload spool must not redirect through a reparse point')
  assert.deepEqual(readdirSync(spool), [], 'Product upload spool retained entries after native exit')
  return { productSpoolEmptyBeforeProfileRemoval: true }
}

/** Read durable tool results from a completed disposable Browser test session. */
export function* browserToolResultEvents(home) {
  const sessions = join(home, 'sessions')
  for (const file of readdirSync(sessions, { recursive: true })) {
    if (!/\.jsonl(?:\.zstd)?$/u.test(file)) continue
    const bytes = readFileSync(join(sessions, file))
    const jsonl = (file.endsWith('.zstd') ? zstdDecompressSync(bytes) : bytes).toString('utf8')
    for (const line of jsonl.split('\n')) {
      if (!line.trim()) continue
      const event = JSON.parse(line)
      if (event.type === 'tool/result') yield event
    }
  }
}

export function observeDropSession(home, dropResults) {
  const matched = new Set()
  for (const event of browserToolResultEvents(home)) {
    const { source, content } = event.data.message
    const callId = source.callId
    const observed = dropResults.get(callId)
    if (!observed) continue
    assert.equal(matched.has(callId), false, 'The durable log repeated a drop result')
    assert.deepEqual(content, [{
      type: 'tool-result', toolCallId: callId, isError: observed.isError,
      content: [{ type: 'text', text: observed.text }],
    }], 'The durable drop result differs from the model input')
    matched.add(callId)
  }
  assert.equal(matched.size, dropResults.size, 'A model-visible drop result is missing from the durable log')
  return { dropResultsReplayed: matched.size }
}

async function main() {
  assert.equal(process.platform, 'win32')
  const cli = process.env.HYDRA_TEST_CLI_ENTRY
  const native = process.env.HYDRA_DESKTOP_RUST_BIN
  assert.ok(cli && native && isAbsolute(cli) && isAbsolute(native) && existsSync(cli) && existsSync(native),
    'Set explicit HYDRA_TEST_CLI_ENTRY and HYDRA_DESKTOP_RUST_BIN candidate paths')
  const scratch = process.env.HYDRA_TEST_BROWSER_DROP_ROOT ?? tmpdir()
  assert.ok(isAbsolute(scratch), 'Set an absolute HYDRA_TEST_BROWSER_DROP_ROOT')
  mkdirSync(scratch, { recursive: true })
  const parent = realpathSync(scratch)
  const home = mkdtempSync(join(parent, 'Hydra Browser Drop '))
  const approved = [
    { name: 'approved first.bin', contents: Buffer.from([0, 1, 2, 127, 128, 255]) },
    { name: 'approved second.txt', contents: Buffer.from('Approved second drop file — tiếng Việt.\n') },
  ].map(file => ({ ...file, path: join(home, file.name) }))
  for (const file of approved) writeFileSync(file.path, file.contents, { flag: 'wx' })
  const revokedPath = join(home, 'revoked fixture.txt')
  writeFileSync(revokedPath, 'This disposable file must never be dropped.\n', { flag: 'wx' })
  const plainText = 'Hydra fixture plain text — tiếng Việt\nsecond line'
  const fixture = dropFixture({ approved, revokedPath, plainText })
  const source = fileURLToPath(import.meta.url)
  const serverSource = fileURLToPath(new URL('./fixtures/browser-native-drop-server.mjs', import.meta.url))
  const sha = async path => { const digest = createHash('sha256'); for await (const chunk of createReadStream(path)) digest.update(chunk); return digest.digest('hex') }
  let proof
  let bindings
  try {
    bindings = { nativeSha256: await sha(native), cliEntrySha256: await sha(cli), driverSha256: await sha(source), serverSha256: await sha(serverSource) }
    fixture.server.listen(0, '127.0.0.1')
    await once(fixture.server, 'listening')
    const origin = 'http://127.0.0.1:' + fixture.server.address().port
    const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
      !/^(HYDRA_|WEBVIEW2_|NODE_OPTIONS$)|KEY|TOKEN|PASSWORD|SECRET/iu.test(name)))
    const { stdout, stderr } = await promisify(execFile)(process.execPath, [cli, 'desktop', '--smoke-browser-hidden'], {
      windowsHide: true, cwd: home, timeout: 180_000,
      env: { ...environment, HYDRA_DESKTOP_RUST_BIN: native, HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'),
        TEMP: home, TMP: home, TMPDIR: home, HYDRA_TELEMETRY_DISABLED: '1',
        DEEPSEEK_API_KEY: 'native-drop-fixture', DEEPSEEK_BASE_URL: origin,
        HYDRA_DESKTOP_BROWSER_FIXTURE: origin + '/', HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'agent-drop' },
    })
    process.stdout.write(stdout); process.stderr.write(stderr)
    assert.match(stdout, /hidden WebView2 Agent drop approvals passed/u)
    const dropProof = fixture.check()
    const spoolProof = observeProductSpool(home)
    proof = { ...dropProof, ...observeDropSession(home, fixture.dropResults), ...spoolProof }
    console.log(JSON.stringify({ event: 'native-drop-spool-teardown-observed', directory: join(home, 'browser-fixture', 'upload-spool'), ...spoolProof }))
    assert.deepEqual(bindings, { nativeSha256: await sha(native), cliEntrySha256: await sha(cli), driverSha256: await sha(source), serverSha256: await sha(serverSource) })
  } catch (error) {
    if (error.stderr) process.stderr.write(error.stderr)
    if (fixture.failure) throw fixture.failure
    throw error
  } finally {
    await fixture.close()
    assert.equal(dirname(home), parent)
    await rm(home, { recursive: true, force: true, maxRetries: 25, retryDelay: 200 })
  }
  assert.equal(existsSync(home), false)
  console.log(JSON.stringify({ event: 'native-browser-drop-accepted', ...bindings, ...proof, privateProfileRemoved: true }))
  console.log('Windows Browser verified trusted file/text drops, exact bytes, policy, stale refs, takeover and assigned tab.')

}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main()
