// Linux sidecar owns a shared Browser fixture and nonce-pinned forwarding proof.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { mkdtempSync, writeFileSync, realpathSync, rmSync, renameSync, unlinkSync, readFileSync, readdirSync, lstatSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, isAbsolute } from 'node:path'
import { createServer } from 'node:http'
import { createInterface } from 'node:readline'
import { ownershipFixture } from './browser-native-ownership-server.mjs'
import { uploadFixture } from './browser-native-upload-server.mjs'

const nonce = process.argv[2]
assert.match(nonce ?? '', /^[a-f0-9]{64}$/u)
const suite = process.argv[3] ?? 'ownership'
assert.ok(['ownership', 'upload'].includes(suite))
const sourceDirectory = process.argv[4]
if (sourceDirectory !== undefined) {
  assert.equal(suite, 'upload')
  assert.ok(isAbsolute(sourceDirectory) && !lstatSync(sourceDirectory).isSymbolicLink())
  assert.equal(realpathSync(sourceDirectory), sourceDirectory)
  const marker = join(sourceDirectory, '.hydra-upload-owner')
  assert.ok(!lstatSync(marker).isSymbolicLink())
  assert.equal(readFileSync(marker, 'ascii'), nonce)
  assert.deepEqual(readdirSync(sourceDirectory), ['.hydra-upload-owner'])
}
const uploadRoot = suite === 'upload' ? mkdtempSync(join(sourceDirectory ?? tmpdir(), 'hydra WSL upload ')) : undefined
let fixture
if (uploadRoot) {
  const path = join(uploadRoot, 'approved fixture.txt')
  const stalePath = join(uploadRoot, 'revoked fixture.txt')
  const contents = Buffer.from(sourceDirectory ? 'Approved WSL mounted upload bytes.\n' : 'Approved WSL rootfs upload bytes.\n')
  writeFileSync(path, contents, { mode: 0o600, flag: 'wx' })
  writeFileSync(stalePath, 'The interrupted approval must not select this file.\n', { mode: 0o600, flag: 'wx' })
  fixture = uploadFixture({ path: realpathSync(path), stalePath: realpathSync(stalePath), contents,
    afterFirstSelection() {
      renameSync(path, path + '.original')
      writeFileSync(path, 'The original Linux path was replaced after selection.\n', { mode: 0o600, flag: 'wx' })
    },
    afterFirstDelivery() { unlinkSync(path); renameSync(path + '.original', path) },
  })
} else { fixture = ownershipFixture() }
let verified = false
let failed = false
const report = value => process.stdout.write(JSON.stringify({ ...value, nonce }) + '\n')
const health = createServer((request, response) => {
  if (request.method !== 'GET' || request.url !== '/ownership-health/' + nonce) { response.writeHead(404).end(); return }
  response.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' }).end(JSON.stringify({
    nonce, fixture: 'http://127.0.0.1:' + fixture.server.address().port,
    platform: process.platform, bind: health.address().address,
  }))
})
const input = createInterface({ input: process.stdin })
try {
  fixture.server.listen(0, '127.0.0.1')
  await once(fixture.server, 'listening')
  health.listen(0, '127.0.0.1')
  await once(health, 'listening')
  report({ event: 'fixture-ready', fixture: 'http://127.0.0.1:' + fixture.server.address().port,
    health: 'http://127.0.0.1:' + health.address().port + '/ownership-health/' + nonce,
    node: process.version, platform: process.platform, bind: fixture.server.address().address, suite,
    ...(sourceDirectory ? { uploadSourceDirectory: sourceDirectory } : {}) })
  for await (const line of input) {
    const command = JSON.parse(line)
    if (command.command === 'stop') break
    assert.equal(command.command, 'verify')
    assert.equal(verified, false)
    const proof = fixture.check()
    verified = true
    report({ event: 'fixture-verified', verified: true, ...(proof ? { upload: { ...proof, sourceMode: sourceDirectory ? 'mounted' : 'rootfs' } } : {}) })
  }
} catch (error) {
  failed = true
  report({ event: 'fixture-error', message: String(error.message ?? error).slice(0, 4000) })
} finally {
  input.close()
  await fixture.close()
  health.closeAllConnections()
  await new Promise(resolve => health.close(resolve))
  if (uploadRoot) rmSync(uploadRoot, { recursive: true })
  report({ event: 'fixture-stopped', verified, uploadFilesRemoved: uploadRoot ? true : undefined })
  process.exitCode = failed ? 1 : 0
}
