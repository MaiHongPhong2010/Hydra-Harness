/** Local volume replies cannot be consumed as forwarded generic Host results. */
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { EventEmitter } from 'node:events'
import type { DesktopPort } from '../src/desktop-bridge.ts'

let previous: PropertyDescriptor | undefined
let messages: Array<Record<string, unknown>>
let bus: EventEmitter

beforeEach(() => {
  previous = Object.getOwnPropertyDescriptor(process, 'parentPort')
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
  if (previous === undefined) Reflect.deleteProperty(process, 'parentPort')
  else Object.defineProperty(process, 'parentPort', previous)
  vi.resetModules()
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
