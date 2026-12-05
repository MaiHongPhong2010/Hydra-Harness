// Fixed lifecycle interventions on the fixture Host's authenticated production pipe.
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { EventEmitter } from 'node:events'
import { createInterface } from 'node:readline'
import { pathToFileURL } from 'node:url'

export function networkTransport(send, deliver, report, { passive = false } = {}) {
  let original, current, settings, replacement, prepared, pending, busy = false, ready = false
  return {
    get ready() { return ready },
    outgoing(message) {
      if (message.type === 'hydra-browser-connect') {
        assert.equal(original, undefined, 'The lifecycle fixture owns exactly one Host Browser connection')
        original = current = message.connectionId; settings = message.settings
      }
      if (message.connectionId === original) {
        if (message.type === 'hydra-browser-line') {
          const call = JSON.parse(message.line)
          if (['network_request', 'network_requests'].includes(call.method)) pending = call.id
          if (passive && call.method === 'cancel_browser_call' && Number.isSafeInteger(call.args?.id)) {
            assert.equal(call.args.id, pending, 'Normal Host cancellation must name its pending Network read')
            assert.equal(busy, false)
            busy = true; report({ kind: 'session-cancel-requested', callId: pending })
          }
        }
        send({ ...message, connectionId: current })
      } else send(message)
    },
    incoming(message) {
      if (message.connectionId === replacement && message.type === 'hydra-browser-line') {
        const line = JSON.parse(message.line)
        if (line.event === 'ready') {
          prepared = replacement; replacement = undefined
          report({ kind: 'replacement-ready' })
          return
        }
      }
      if (message.type === 'hydra-browser-close' && message.connectionId === original && current !== original) {
        report({ kind: 'old-connection-closed' }); return
      }
      if ([original, current].includes(message.connectionId) && message.type === 'hydra-browser-line') {
        const line = JSON.parse(message.line)
        if (message.connectionId === original && line.event === 'ready') ready = true
        if (line.id === pending) {
          if (busy) { assert.equal(line.ok, false, 'The revoked native read returned evidence'); report({ kind: passive ? 'session-cancel-refused' : 'revoked-read', error: line.error, ...passive ? { callId: line.id } : {} }); busy = false }
          pending = undefined
        }
        deliver({ ...message, connectionId: original })
      } else deliver(message.connectionId === current ? { ...message, connectionId: original } : message)
    },
    intervene(operation) {
      assert.equal(passive, false, 'The session cancellation observer cannot inject native interventions')
      if (operation === 'prepare') {
        assert.ok(original && current === original && settings && !pending && !busy && !replacement && !prepared)
        replacement = randomUUID()
        send({ type: 'hydra-browser-connect', connectionId: replacement, settings })
        return
      }
      assert.ok(original && current && settings && Number.isSafeInteger(pending) && !busy)
      assert.ok(['cancel', 'replace'].includes(operation))
      busy = true
      if (operation === 'cancel') {
        send({ type: 'hydra-browser-line', connectionId: current,
          line: JSON.stringify({ method: 'cancel_browser_call', args: { id: pending } }) })
      } else {
        assert.ok(current === original && prepared)
        const prior = current
        current = prepared; prepared = undefined
        send({ type: 'hydra-browser-disconnect', connectionId: prior })
      }
    },
  }
}

async function main() {
  const token = process.env.HYDRA_DESKTOP_BRIDGE_TOKEN, secret = process.env.HYDRA_TEST_NETWORK_TRANSPORT_SECRET
  const cli = process.env.HYDRA_TEST_NETWORK_CLI_ENTRY, base = new URL(process.env.DEEPSEEK_BASE_URL)
  assert.equal(process.env.HYDRA_RUST_DESKTOP_HOST, '1')
  assert.equal(process.env.HYDRA_DESKTOP_BROWSER_NETWORK_LIFECYCLE, '1')
  assert.match(token, /^[a-f0-9]{64}$/u); assert.match(secret, /^[a-f0-9]{64}$/u)
  assert.equal(base.protocol, 'http:'); assert.equal(base.hostname, '127.0.0.1')
  assert.ok(cli && /^[A-Za-z]:[\\/]/u.test(cli))
  const bus = new EventEmitter(), reports = []
  const transport = networkTransport(message => process.stdout.write('HYDRA_DESKTOP_BRIDGE:' + JSON.stringify({ token, message }) + '\n'),
    message => bus.emit('message', message), report => reports.push(report),
    { passive: process.env.HYDRA_DESKTOP_BROWSER_NETWORK_SESSION_CANCEL === '1' })
  const lines = createInterface({ input: process.stdin })
  lines.on('line', line => {
    if (Buffer.byteLength(line) > 8 * 1024 * 1024) return
    let frame
    try { frame = JSON.parse(line) } catch { return }
    if (frame.token === token) transport.incoming(frame.message)
  })
  Object.defineProperty(process, 'parentPort', { configurable: true, value: {
    postMessage: message => transport.outgoing(message),
    on: (event, listener) => bus.on(event, listener), off: (event, listener) => bus.off(event, listener),
  } })
  let polling = false
  const timer = setInterval(async () => {
    if (polling || !transport.ready) return
    polling = true
    try {
      const response = await fetch(new URL('network/transport', base), { method: 'POST',
        headers: { authorization: 'Bearer ' + secret }, body: JSON.stringify({ reports: reports.splice(0) }), signal: AbortSignal.timeout(2_000) })
      assert.equal(response.status, 200)
      const command = await response.json()
      if (command.operation) transport.intervene(command.operation)
    } catch (error) { process.stderr.write('Network fixture transport failed: ' + String(error) + '\n'); process.exit(1) }
    finally { polling = false }
  }, 50)
  timer.unref()
  process.argv[1] = cli
  await import(pathToFileURL(cli).href)
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main()
