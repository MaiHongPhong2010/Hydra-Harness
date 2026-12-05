// Linux sidecar: own the exact shared ownership fixture and expose nonce-pinned forwarding proof.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { createServer } from 'node:http'
import { createInterface } from 'node:readline'
import { ownershipFixture } from './browser-native-ownership-server.mjs'

const nonce = process.argv[2]
assert.match(nonce ?? '', /^[a-f0-9]{64}$/u)
const fixture = ownershipFixture()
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
    node: process.version, platform: process.platform, bind: fixture.server.address().address })
  for await (const line of input) {
    const command = JSON.parse(line)
    if (command.command === 'stop') break
    assert.equal(command.command, 'verify')
    assert.equal(verified, false)
    fixture.check()
    verified = true
    report({ event: 'fixture-verified', verified: true })
  }
} catch (error) {
  failed = true
  report({ event: 'fixture-error', message: String(error.message ?? error).slice(0, 4000) })
} finally {
  input.close()
  await fixture.close()
  health.closeAllConnections()
  await new Promise(resolve => health.close(resolve))
  report({ event: 'fixture-stopped', verified })
  process.exitCode = failed ? 1 : 0
}
