import { afterEach, describe, expect, it, vi } from 'vitest'
import { BrowserHub } from '../src/runtime.ts'
import { browserProfileKey } from '../src/profile.ts'
import * as profile from '../src/profile.ts'

const directory = { hostId: 'host', currentDeviceId: null, devices: [], pollIntervalMs: 10 }
const description = { source: 'browser' as const, platform: 'Windows', browserName: 'Chrome', evidence: {}, missing: {} }

afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks() })

function setup() {
  vi.stubGlobal('location', new URL('http://127.0.0.1:3080/'))
  vi.stubGlobal('indexedDB', undefined)
  const streams: ReadableStreamDefaultController<Uint8Array>[] = []
  const records: {
    method: string
    headers: Headers
    body: unknown
    signal: AbortSignal
    credentials: RequestCredentials | undefined
  }[] = []
  let canceled = 0
  const replies = new Map<string, () => Response>()
  const fetcher = vi.fn(async (input: URL, init: RequestInit) => {
    const method = input.pathname.split('/').at(-1)!
    expect(typeof init.body).toBe('string')
    records.push({
      method, headers: new Headers(init.headers), body: JSON.parse(init.body as string),
      signal: init.signal!, credentials: init.credentials,
    })
    const reply = replies.get(method)
    if (reply) return reply()
    if (method === 'bind') return Response.json({ token: 'fixture-credential', hostId: 'host' })
    if (method === 'list') return Response.json(directory)
    if (method === 'requestLogout') return Response.json({ status: 'completed', issuers: [{ issuer: 'local-web', state: 'revoked' }] })
    if (method === 'presence') return new Response(new ReadableStream<Uint8Array>({
      start(controller) { streams.push(controller) },
      cancel() { canceled++ },
    }))
    return Response.json(null)
  })
  vi.stubGlobal('fetch', fetcher)
  const runtime = new BrowserHub(() => description)
  const send = (frame: unknown, stream = 0): void => {
    streams[stream]!.enqueue(new TextEncoder().encode(JSON.stringify(frame) + '\n'))
  }
  return { runtime, fetcher, records, streams, send, replies, canceled: () => canceled }
}

describe('browser device presence', () => {
  it('admits once, waits for presence before describing, and cancels the owned stream', async () => {
    const fixture = setup()
    fixture.runtime.start()
    fixture.runtime.start()
    await vi.waitFor(() => { expect(fixture.streams).toHaveLength(1) })
    expect(fixture.records.map(record => record.method)).toEqual(['bind', 'presence'])
    fixture.send({ hostId: 'host', recognition: 'browser-profile' })
    await vi.waitFor(() => { expect(fixture.records.map(record => record.method)).toEqual([
      'bind', 'presence', 'reportBrowserDetails', 'list',
    ]) })
    expect(fixture.records[2]!.body).toEqual({ platform: 'Windows', browserName: 'Chrome' })
    expect(fixture.records[0]!.headers.has('Authorization')).toBe(false)
    expect(fixture.records.slice(1).every(record => record.headers.get('Authorization') === 'Bearer fixture-credential')).toBe(true)
    expect(fixture.runtime.available).toBe(true)
    await fixture.runtime.dispose()
    expect(fixture.runtime.available).toBe(false)
    expect(fixture.canceled()).toBe(1)
    expect(fixture.records.every(record => record.signal.aborted)).toBe(true)
  })

  it('reuses the admitted credential after a transport ends and refreshes browser details', async () => {
    const fixture = setup()
    fixture.runtime.start()
    await vi.waitFor(() => { expect(fixture.streams).toHaveLength(1) })
    fixture.send({ hostId: 'host', recognition: null })
    await vi.waitFor(() => { expect(fixture.records.filter(record => record.method === 'list')).toHaveLength(1) })
    fixture.streams[0]!.close()
    await vi.waitFor(() => { expect(fixture.streams).toHaveLength(2) })
    fixture.send({ hostId: 'host', recognition: null }, 1)
    await vi.waitFor(() => { expect(fixture.records.filter(record => record.method === 'reportBrowserDetails')).toHaveLength(2) })
    expect(fixture.records.filter(record => record.method === 'bind')).toHaveLength(1)
    await fixture.runtime.dispose()
  })

  it('stops a revoked admission without silently signing in again', async () => {
    const fixture = setup()
    fixture.replies.set('list', () => new Response(null, { status: 401 }))
    fixture.runtime.start()
    await vi.waitFor(() => { expect(fixture.streams).toHaveLength(1) })
    fixture.send({ hostId: 'host', recognition: null })
    await vi.waitFor(() => { expect(fixture.runtime.available).toBe(false) })
    await fixture.runtime.dispose()
    expect(fixture.records.filter(record => record.method === 'bind')).toHaveLength(1)
    expect(fixture.canceled()).toBe(1)
  })

  it.each([403, 404, 405, 501])('leaves an unsupported %s carrier unavailable', async (status) => {
    const fixture = setup()
    fixture.replies.set('bind', () => new Response(null, { status }))
    fixture.runtime.start()
    await vi.waitFor(() => { expect(fixture.fetcher).toHaveBeenCalledTimes(1) })
    await fixture.runtime.dispose()
    expect(fixture.runtime.available).toBe(false)
    expect(fixture.streams).toHaveLength(0)
  })

  it('preserves the directory and issuer logout fields exposed to callers', async () => {
    const fixture = setup()
    fixture.runtime.start()
    await vi.waitFor(() => { expect(fixture.streams).toHaveLength(1) })
    expect(await fixture.runtime.list()).toEqual(directory)
    expect(await fixture.runtime.requestLogout('other-device')).toEqual({
      status: 'completed', issuers: [{ issuer: 'local-web', state: 'revoked' }],
    })
    expect(fixture.records.at(-1)!.body).toEqual({ deviceId: 'other-device' })
    await fixture.runtime.signOut()
    expect(fixture.records.at(-1)!.method).toBe('signOut')
    expect(fixture.runtime.available).toBe(false)
  })

  it('keeps the admitted connection after a provisional caller is refused device logout', async () => {
    const fixture = setup()
    fixture.runtime.start()
    await vi.waitFor(() => { expect(fixture.streams).toHaveLength(1) })
    fixture.replies.set('requestLogout', () => new Response(null, { status: 403 }))
    await expect(fixture.runtime.requestLogout('other-device')).rejects.toThrow('Device Hub request failed (403).')
    expect(fixture.runtime.available).toBe(true)
    expect(await fixture.runtime.list()).toEqual(directory)
    expect(fixture.records.at(-1)!.headers.get('Authorization')).toBe('Bearer fixture-credential')
    expect(fixture.canceled()).toBe(0)
    await fixture.runtime.dispose()
    expect(fixture.records.filter(record => record.method === 'bind')).toHaveLength(1)
  })

  it('cancels disposal during the retry delay', async () => {
    const fixture = setup()
    fixture.replies.set('bind', () => new Response(null, { status: 503 }))
    fixture.runtime.start()
    await vi.waitFor(() => { expect(fixture.fetcher).toHaveBeenCalledTimes(1) })
    await fixture.runtime.dispose()
    expect(fixture.fetcher).toHaveBeenCalledTimes(1)
  })

  it('returns no profile evidence when browser storage is absent or already cancelled', async () => {
    setup()
    expect(await browserProfileKey(new AbortController().signal)).toBeUndefined()
    const controller = new AbortController()
    controller.abort()
    expect(await browserProfileKey(controller.signal)).toBeUndefined()
  })

  it.each(['http://workspace.example/', 'https://workspace.example/'])('keeps pages without native remote admission inactive at %s', async (url) => {
    const fixture = setup()
    vi.stubGlobal('location', new URL(url))
    fixture.runtime.start()
    await fixture.runtime.dispose()
    expect(fixture.fetcher).not.toHaveBeenCalled()
  })

  it('admits a remote native HTTPS browser through its cookie and reuses it after reconnect', async () => {
    const fixture = setup()
    vi.stubGlobal('location', new URL('https://192.168.1.5:3080/'))
    vi.stubGlobal('__HYDRA_BOOT__', { pluginEventsTransport: 'websocket' })
    fixture.replies.set('bind', () => Response.json({ token: null, hostId: 'host' }))
    vi.spyOn(profile, 'browserProfileKey').mockResolvedValue('550e8400-e29b-41d4-a716-446655440000')
    fixture.runtime.start()
    await vi.waitFor(() => { expect(fixture.streams).toHaveLength(1) })
    expect(fixture.runtime.available).toBe(true)
    fixture.send({ hostId: 'host', recognition: 'browser-profile' })
    await vi.waitFor(() => { expect(fixture.records.find(record => record.method === 'reportRecognition')?.body).toEqual({
      source: 'browser-profile', evidence: '550e8400-e29b-41d4-a716-446655440000',
    }) })
    fixture.streams[0]!.close()
    await vi.waitFor(() => { expect(fixture.streams).toHaveLength(2) })
    fixture.send({ hostId: 'host', recognition: null }, 1)
    await vi.waitFor(() => { expect(fixture.records.filter(record => record.method === 'reportBrowserDetails')).toHaveLength(2) })
    expect(await fixture.runtime.list()).toEqual(directory)
    expect(fixture.records.filter(record => record.method === 'bind')).toHaveLength(1)
    expect(fixture.records.every(record => record.credentials === 'same-origin' && !record.headers.has('Authorization'))).toBe(true)
    await fixture.runtime.signOut()
    expect(fixture.runtime.available).toBe(false)
    expect(fixture.records.at(-1)?.method).toBe('signOut')
  })

  it('stops a revoked cookie admission and never exchanges it for a local bearer', async () => {
    const fixture = setup()
    vi.stubGlobal('location', new URL('https://workspace.example/'))
    vi.stubGlobal('__HYDRA_BOOT__', { pluginEventsTransport: 'websocket' })
    fixture.replies.set('bind', () => Response.json({ token: null, hostId: 'host' }))
    fixture.runtime.start()
    await vi.waitFor(() => { expect(fixture.streams).toHaveLength(1) })
    fixture.replies.set('list', () => new Response(null, { status: 401 }))
    await expect(fixture.runtime.list()).rejects.toThrow('Device Hub is unavailable')
    expect(fixture.runtime.available).toBe(false)
    fixture.runtime.start()
    await fixture.runtime.dispose()
    expect(fixture.records.filter(record => record.method === 'bind')).toHaveLength(1)
    expect(fixture.canceled()).toBe(1)
    expect(fixture.records.every(record => !record.headers.has('Authorization'))).toBe(true)
  })

  it.each([401, 404, 501])('leaves refused or disabled native HTTPS admission unavailable at %s', async (status) => {
    const fixture = setup()
    vi.stubGlobal('location', new URL('https://workspace.example/'))
    vi.stubGlobal('__HYDRA_BOOT__', { pluginEventsTransport: 'websocket' })
    fixture.replies.set('bind', () => new Response(null, { status }))
    fixture.runtime.start()
    await vi.waitFor(() => { expect(fixture.fetcher).toHaveBeenCalledOnce() })
    await fixture.runtime.dispose()
    expect(fixture.runtime.available).toBe(false)
    expect(fixture.streams).toHaveLength(0)
  })

  it('keeps native nonlocal HTTP inactive and refuses null-token local HTTP admissions', async () => {
    const remote = setup()
    vi.stubGlobal('location', new URL('http://192.168.1.5:3080/'))
    vi.stubGlobal('__HYDRA_BOOT__', { pluginEventsTransport: 'websocket' })
    remote.runtime.start()
    await remote.runtime.dispose()
    expect(remote.fetcher).not.toHaveBeenCalled()
    const local = setup()
    local.replies.set('bind', () => Response.json({ token: null, hostId: 'host' }))
    local.runtime.start()
    await vi.waitFor(() => { expect(local.fetcher).toHaveBeenCalledOnce() })
    await local.runtime.dispose()
    expect(local.runtime.available).toBe(false)
    expect(local.streams).toHaveLength(0)
  })
})
