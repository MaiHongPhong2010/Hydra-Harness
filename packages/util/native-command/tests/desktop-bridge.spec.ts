/** Local volume replies cannot be consumed as forwarded generic Host results. */
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { EventEmitter } from 'node:events'
import { PassThrough } from 'node:stream'
import type { DesktopPort } from '../src/desktop-bridge.ts'

let previous: PropertyDescriptor | undefined
let previousInput: PropertyDescriptor | undefined
let input: PassThrough | undefined
let messages: Array<Record<string, unknown>>
let bus: EventEmitter

beforeEach(() => {
  previous = Object.getOwnPropertyDescriptor(process, 'parentPort')
  previousInput = Object.getOwnPropertyDescriptor(process, 'stdin')
  input = undefined
  messages = []
  bus = new EventEmitter()
  const port: DesktopPort = {
    postMessage: (message) => { messages.push(message as Record<string, unknown>) },
    on: (event, listener) => { bus.on(event, listener) },
    off: (event, listener) => { bus.off(event, listener) },
  }
  Object.defineProperty(process, 'parentPort', { configurable: true, value: port })
})

afterEach(() => {
  input?.end()
  if (previousInput !== undefined) Object.defineProperty(process, 'stdin', previousInput)
  if (previous === undefined) Reflect.deleteProperty(process, 'parentPort')
  else Object.defineProperty(process, 'parentPort', previous)
  vi.restoreAllMocks()
  vi.unstubAllEnvs()
  vi.resetModules()
})

it('rejects native requests without an owned Desktop transport', async () => {
  Reflect.deleteProperty(process, 'parentPort')
  vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
  const { desktopPort, desktopNativeRequest } = await import('../src/desktop-bridge.ts')
  expect(desktopPort()).toBeUndefined()
  await expect(desktopNativeRequest('pick-directory', undefined, new AbortController().signal))
    .rejects.toThrow('Desktop native bridge is unavailable')
})

it.each([undefined, 'wrong-token'])('rejects an unauthenticated stdio launch with token %s', async (token) => {
  Reflect.deleteProperty(process, 'parentPort')
  vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
  vi.stubEnv('HYDRA_DESKTOP_BRIDGE_TOKEN', token)
  const { desktopPort } = await import('../src/desktop-bridge.ts')
  expect(() => desktopPort('browser')).toThrow('launch token is invalid')
})

it('authenticates bounded stdio frames and keeps Rust native actions off the Browser pipe', async () => {
  Reflect.deleteProperty(process, 'parentPort')
  vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
  vi.stubEnv('HYDRA_DESKTOP_BRIDGE_TOKEN', 'a'.repeat(64))
  vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
  input = new PassThrough()
  Object.defineProperty(process, 'stdin', { configurable: true, value: input })
  const write = vi.spyOn(process.stdout, 'write').mockImplementation(() => true)
  const { desktopPort, DESKTOP_BRIDGE_PREFIX } = await import('../src/desktop-bridge.ts')
  expect(desktopPort()).toBeUndefined()
  const port = desktopPort('browser')!
  expect(desktopPort('browser')).toBe(port)
  const receive = vi.fn()
  port.on('message', receive)
  input.write(`${' '.repeat(8 * 1024 * 1024 + 1)}\nnot JSON\n`)
  for (const frame of [null, 'ignored', {}, { token: 'wrong', message: 'ignored' }, { token: 'a'.repeat(64) }]) {
    input.write(`${JSON.stringify(frame)}\n`)
  }
  input.write(`${JSON.stringify({ token: 'a'.repeat(64), message: { type: 'accepted' } })}\n`)
  expect(receive.mock.calls).toEqual([[{ type: 'accepted' }]])
  port.off('message', receive)
  input.write(`${JSON.stringify({ token: 'a'.repeat(64), message: 'after unsubscribe' })}\n`)
  expect(receive).toHaveBeenCalledTimes(1)
  port.postMessage({ type: 'outbound' })
  expect(write).toHaveBeenCalledWith(`${DESKTOP_BRIDGE_PREFIX}${JSON.stringify({
    token: 'a'.repeat(64), message: { type: 'outbound' },
  })}\n`)
})

it('correlates Browser consent, vault and download replies with their owning requests', async () => {
  const bridge = await import('../src/desktop-bridge.ts')
  const signal = new AbortController().signal
  const cases = [
    { run: () => bridge.desktopNativeRequest('pick-directory', undefined, signal),
      sent: { type: 'hydra-native-request', operation: 'pick-directory' }, reply: 'hydra-native-result' },
    { run: () => bridge.desktopNativeRevealDownload('C:\\file.txt', signal),
      sent: { type: 'desktop-native-reveal-download', path: 'C:\\file.txt' }, reply: 'desktop-native-reveal-download-result' },
    { run: () => bridge.desktopNativeAutofillCrypt('protect', 'dGVzdA==', signal),
      sent: { type: 'desktop-native-autofill-crypt', operation: 'protect', data: 'dGVzdA==' }, reply: 'desktop-native-autofill-result' },
    { run: () => bridge.desktopNativeConfirmAutofill('https://example.test', signal),
      sent: { type: 'desktop-native-autofill-confirm', origin: 'https://example.test' }, reply: 'desktop-native-autofill-result' },
    { run: () => bridge.desktopNativeConfirmAnnotation('https://example.test', 4, signal),
      sent: { type: 'desktop-native-annotation-confirm', origin: 'https://example.test', windowKey: 4 },
      reply: 'desktop-native-browser-consent-result' },
  ]
  for (const entry of cases) {
    let settled = false
    const pending = entry.run().then((value) => { settled = true; return value })
    const requestId = messages.at(-1)?.requestId
    expect(typeof requestId).toBe('string')
    expect(messages.at(-1)).toEqual({ ...entry.sent, requestId })
    for (const frame of [null, 'ignored', {}, { type: entry.reply }, { type: entry.reply, requestId: 'other' }]) {
      bus.emit('message', frame)
    }
    await Promise.resolve()
    expect(settled).toBe(false)
    bus.emit('message', { data: { type: entry.reply, requestId, error: 0 } })
    expect(await pending).toBeUndefined()
    expect(bus.listenerCount('message')).toBe(0)
  }
})

it('does not admit pre-aborted work and converts non-Error cancellation reasons', async () => {
  const { desktopNativeRequest } = await import('../src/desktop-bridge.ts')
  expect(() => desktopNativeRequest('pick-directory', undefined, AbortSignal.abort(new Error('already cancelled'))))
    .toThrow('already cancelled')
  expect(messages).toEqual([])
  const controller = new AbortController()
  const pending = desktopNativeRequest('pick-directory', undefined, controller.signal)
  const rejected = expect(pending).rejects.toThrow('user takeover')
  controller.abort('user takeover')
  await rejected
  expect(messages.at(-1)).toEqual({ type: 'hydra-native-cancel', requestId: messages[0]?.requestId })
  expect(bus.listenerCount('message')).toBe(0)
})

it('uses a dedicated local result while generic operations keep their own reply', async () => {
  const { desktopNativeResolveVolumeRoot, desktopNativeRequest } = await import('../src/desktop-bridge.ts')
  const signal = new AbortController().signal
  const root = '\\\\?\\Volume{12345678-1234-1234-1234-123456789abc}\\'
  let volumeSettled = false
  const volume = desktopNativeResolveVolumeRoot(root, signal).then((value) => { volumeSettled = true; return value })
  const generic = desktopNativeRequest('open-path', 'C:\\owned.txt', signal)
  const volumeId = messages[0]?.requestId
  const genericId = messages[1]?.requestId
  expect(messages[0]).toMatchObject({ type: 'desktop-native-volume-root', path: root })
  expect(volumeId).not.toBe(genericId)
  bus.emit('message', { type: 'hydra-native-result', requestId: volumeId, value: 'wrong namespace' })
  await Promise.resolve()
  expect(volumeSettled).toBe(false)
  bus.emit('message', { type: 'hydra-native-result', requestId: genericId, value: true })
  expect(await generic).toBe(true)
  bus.emit('message', { type: 'desktop-native-volume-root-result', requestId: volumeId, value: 'C:\\' })
  expect(await volume).toBe('C:\\')
  expect(bus.listenerCount('message')).toBe(0)
})

it('propagates native lookup errors and releases an aborted local request', async () => {
  const { desktopNativeResolveVolumeRoot } = await import('../src/desktop-bridge.ts')
  const aborted = new AbortController()
  const pending = desktopNativeResolveVolumeRoot('volume root', aborted.signal)
  const rejected = expect(pending).rejects.toThrow('cancelled')
  aborted.abort(new Error('cancelled'))
  await rejected
  expect(messages[1]?.type).toBe('hydra-native-cancel')
  expect(bus.listenerCount('message')).toBe(0)
  const failure = desktopNativeResolveVolumeRoot('volume root', new AbortController().signal)
  bus.emit('message', { type: 'desktop-native-volume-root-result', requestId: messages[2]?.requestId, error: 'Unresolvable volume' })
  await expect(failure).rejects.toThrow('Unresolvable volume')
})
