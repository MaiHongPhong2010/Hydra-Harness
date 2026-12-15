import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { setImmediate as turn } from 'node:timers/promises'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/shared_texture_bridge.js', import.meta.url), 'utf8')
const origin = 'http://127.0.0.1:49311'

function install(overrides = {}) {
  const requests = []
  const events = new EventTarget()
  const track = Object.assign(new EventTarget(), { stop() {} })
  const media = Promise.withResolvers()
  const frames = []
  const reader = { read: async () => ({ value: frames.shift() }), cancel: async () => {} }
  const window = {
    chrome: { webview: { getTextureStream: () => media.promise } },
    __TAURI_INTERNALS__: {
      async invoke(command, { request }) {
        assert.equal(command, 'shared_texture_event')
        requests.push(request)
      },
    },
  }
  runInNewContext(source + '(' + JSON.stringify(origin) + ')', {
    window, top: window, location: { origin, pathname: '/' }, crypto, VideoFrame: class {},
    addEventListener: events.addEventListener.bind(events),
    MediaStreamTrackProcessor: class { readable = { getReader: () => reader } },
    ...overrides,
  })
  const emit = (kind, connectionId, id, metadata) => events.dispatchEvent(
    new CustomEvent('hydra:shared-texture', { detail: { kind, connectionId, id, metadata } }),
  )
  return {
    api: window.hydraSharedTexture, emit, requests, frames,
    ready: () => media.resolve({ getVideoTracks: () => [track] }),
  }
}

test('only the top-level native document with a supported video API receives a frame bridge', () => {
  assert.equal(install({ top: {} }).api, undefined)
  assert.equal(install({ location: { origin, pathname: '/preview' } }).api, undefined)
  assert.equal(install({ location: { origin: 'https://example.invalid', pathname: '/' } }).api, undefined)
  assert.equal(install({ MediaStreamTrackProcessor: undefined }).api, undefined)
})

test('metadata can arrive before the video track and release waits for native settlement', async () => {
  const { api, emit, requests, frames, ready } = install()
  let lease
  const stop = api.onFrame(value => { lease = value })
  assert.throws(() => api.onFrame(() => {}), /one frame listener/)
  await turn()
  const [{ connectionId }] = requests
  let closes = 0
  const frame = { close() { closes++ } }
  frames.push(frame)
  emit('start', connectionId)
  emit('frame', connectionId, 'first', { ordinal: 1 })
  await turn()
  assert.equal(lease, undefined)
  ready()
  await turn()
  assert.equal(lease.frame, frame)
  assert.equal(lease.metadata.ordinal, 1)
  stop()
  assert.equal(closes, 0)
  const { release } = lease
  release()
  release()
  await turn()
  assert.equal(closes, 1)
  assert.deepEqual(requests.map(request => request.kind), ['subscribe', 'delivered', 'release'])
  emit('settled', connectionId, 'stale')
  assert.equal(requests.length, 3)
  emit('settled', connectionId, 'first')
  assert.equal(requests.at(-1).kind, 'disconnect')
})

test('loss closes a held frame and renews the subscription without accepting stale receipts', async () => {
  const { api, emit, requests, frames, ready } = install()
  const leases = []
  const stop = api.onFrame(lease => leases.push(lease))
  await turn()
  const [{ connectionId }] = requests
  let closes = 0
  frames.push({ close() { closes++ } })
  ready()
  emit('start', connectionId)
  emit('frame', connectionId, 'previous')
  await turn()
  emit('lost', connectionId)
  leases[0].release()
  emit('frame', connectionId, 'ignored')
  await turn()
  assert.equal(closes, 1)
  assert.equal(leases.length, 1)
  assert.deepEqual(requests.map(request => request.kind), ['subscribe', 'delivered', 'subscribe'])
  assert.notEqual(requests.at(-1).connectionId, connectionId)
  stop()
})
