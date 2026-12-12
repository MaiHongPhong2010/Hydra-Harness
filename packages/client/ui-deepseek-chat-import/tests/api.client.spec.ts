// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { archiveError, importAccount, readLimits, uploadArchive } from '../src/client/api.ts'

const limits = { maxUploadBytes: 1024, maxSessions: 3, account: false }
const result = {
  workspaceId: 'project', workspacePath: '/project', sessionIds: ['one'], conversationCount: 3, omittedByLimit: 1,
  skipped: [{ conversationId: 'bad', title: null, reason: 'invalid-conversation' }],
}
const zip = new File(['zip'], 'deepseek.zip', { type: 'application/zip' })
const encode = new TextEncoder()

function requestBody(init: RequestInit): Record<string, unknown> {
  if (typeof init.body !== 'string') throw new Error('Expected a JSON request')
  const value: unknown = JSON.parse(init.body)
  if (value === null || typeof value !== 'object' || Array.isArray(value)) throw new Error('Expected a JSON object')
  return value as Record<string, unknown>
}

function stubFetch(send: unknown): void {
  vi.stubGlobal('fetch', send)
  vi.stubGlobal('__HYDRA_TRANSPORT__', { fetch: send })
}

function response(lines: unknown[], split = false): Response {
  const bytes = encode.encode(lines.map(line => JSON.stringify(line)).join('\n') + '\n')
  return new Response(new ReadableStream({
    start(controller) {
      if (split) for (const byte of bytes) controller.enqueue(Uint8Array.of(byte))
      else controller.enqueue(bytes)
      controller.close()
    },
  }), { headers: { 'content-type': 'application/x-ndjson' } })
}

afterEach(() => { vi.unstubAllGlobals() })

describe('DeepSeek import transport', () => {
  it('uses the default page carrier and preserves explicit and fallback Host limit failures', async () => {
    vi.stubGlobal('__HYDRA_TRANSPORT__', undefined)
    for (const error of [{ message: 'Import disabled' }, {}]) {
      vi.stubGlobal('fetch', vi.fn(async (_url: URL, init: RequestInit) => Response.json({
        type: 'server-response', rpcId: requestBody(init).rpcId, result: { ok: false, error },
      })))
      await expect(readLimits(new AbortController().signal)).rejects.toThrow('message' in error ? error.message : 'Could not read import limits.')
    }
    vi.stubGlobal('fetch', vi.fn(async () => new Response(null, { status: 503 })))
    await expect(readLimits(new AbortController().signal)).rejects.toThrow('unavailable')
    vi.stubGlobal('fetch', vi.fn(async (_url: URL, init: RequestInit) => Response.json({ type: 'server-response', rpcId: requestBody(init).rpcId, result: { ok: true, value: { ...limits, maxSessions: 0 } } })))
    await expect(readLimits(new AbortController().signal)).rejects.toThrow('invalid import limits')
  })

  it('accepts a final line without a newline and nullable download lengths', async () => {
    const progress = vi.fn()
    stubFetch(vi.fn(async () => new Response('\n' + JSON.stringify({ type: 'download', received: 2, total: null }) + '\n' + JSON.stringify({ type: 'outcome', outcome: { ok: true, value: { ...result, skipped: [{ conversationId: 'x', title: 'Title', reason: 'invalid' }] } } }), { headers: { 'content-type': 'application/x-ndjson' } })))
    expect((await importAccount('project', new AbortController().signal, progress)).skipped[0]?.title).toBe('Title')
    expect(progress).toHaveBeenCalledWith({ type: 'download', received: 2, total: null })
  })

  it.each([
    null, { type: 'outcome', outcome: { ok: true, value: result, reusedExportAt: -1 } },
    { type: 'outcome', outcome: { ok: true, value: { ...result, sessionIds: [1] } } },
    { type: 'outcome', outcome: { ok: true, value: { ...result, skipped: [{ conversationId: 'x', title: 3, reason: 'bad' }] } } },
    { type: 'outcome', outcome: { ok: false, error: {} } },
  ])('rejects malformed acknowledgements %j', async (frame) => {
    stubFetch(vi.fn(async () => response([frame])))
    await expect(importAccount('project', new AbortController().signal, vi.fn())).rejects.toThrow()
  })

  it('rejects oversized complete and unfinished progress frames and handles reader cancellation failure', async () => {
    for (const text of ['x'.repeat(4 * 1024 * 1024 + 1), 'x'.repeat(4 * 1024 * 1024 + 1) + '\n']) {
      stubFetch(vi.fn(async () => new Response(text, { headers: { 'content-type': 'application/x-ndjson' } })))
      await expect(importAccount('project', new AbortController().signal, vi.fn())).rejects.toThrow('exceeds its limit')
    }
    const cancel = vi.fn(async () => { throw new Error('closed') })
    stubFetch(vi.fn(async () => new Response(new ReadableStream({ start(stream) { stream.enqueue(encode.encode('null\n')) }, cancel }), { headers: { 'content-type': 'application/x-ndjson' } })))
    await expect(importAccount('project', new AbortController().signal, vi.fn())).rejects.toThrow('invalid import stream')
    expect(cancel).toHaveBeenCalledOnce()
  })

  it('rejects HTTP failures, missing bodies and incorrect stream media types', async () => {
    for (const value of [new Response(null, { status: 503 }), new Response(null), new Response('body', { headers: { 'content-type': 'text/plain' } })]) {
      stubFetch(vi.fn(async () => value))
      await expect(importAccount('project', new AbortController().signal, vi.fn())).rejects.toThrow()
    }
  })

  it('settles cancellation failure while aborting an account import stream', async () => {
    const controller = new AbortController()
    const cancel = vi.fn(async () => { throw new Error('closed') })
    stubFetch(vi.fn(async () => new Response(new ReadableStream({
      start(stream) { stream.enqueue(encode.encode('{"type":"download","received":1,"total":null}\n')) }, cancel,
    }), { headers: { 'content-type': 'application/x-ndjson' } })))
    await expect(importAccount('project', controller.signal, () => { controller.abort() })).rejects.toMatchObject({ name: 'AbortError' })
    expect(cancel).toHaveBeenCalledOnce()
  })
  it('validates correlated limits and file choices before upload', async () => {
    const send = vi.fn(async (_url: URL, init: RequestInit) => {
      const sent = requestBody(init)
      expect(sent.method).toBe('deepseekChatImport/limits')
      expect(sent.payload).toEqual({ args: {} })
      return Response.json({ type: 'server-response', rpcId: sent.rpcId, result: { ok: true, value: limits } })
    })
    stubFetch(send)
    expect(await readLimits(new AbortController().signal)).toEqual(limits)
    expect(archiveError(zip, limits)).toBeUndefined()
    expect(archiveError(new File(['plain'], 'notes.txt'), limits)).toContain('ZIP')
    expect(archiveError(new File(['x'.repeat(1025)], 'data.zip'), limits)).toContain('limit')
    expect(archiveError(new File([], 'data.zip'), limits)).toContain('empty')
  })

  it('rejects uncorrelated limits', async () => {
    stubFetch(vi.fn(async () => Response.json({ type: 'server-response', rpcId: 'wrong', result: { ok: true, value: limits } })))
    await expect(readLimits(new AbortController().signal)).rejects.toThrow('invalid import limits')
  })

  it('reads split UTF-8 lines and returns only an acknowledged outcome', async () => {
    const send = vi.fn(async (_url: URL, _init: RequestInit) => response([
      { type: 'progress', done: 0, total: 1 }, { type: 'progress', done: 1, total: 1 },
      { type: 'outcome', outcome: { ok: true, value: { ...result, workspacePath: '/dữ liệu' } } },
    ], true))
    stubFetch(send)
    const progress = vi.fn()
    const imported = await uploadArchive(zip, 'project space', new AbortController().signal, progress)
    expect(imported.workspacePath).toBe('/dữ liệu')
    expect(progress.mock.calls).toEqual([[{ type: 'progress', done: 0, total: 1 }], [{ type: 'progress', done: 1, total: 1 }]])
    const [url, init] = send.mock.calls[0] as unknown as [URL, RequestInit]
    expect(url.searchParams.get('workspaceId')).toBe('project space')
    expect(init.body).toBe(zip)
  })

  it('reports account export and download phases with a reused timestamp', async () => {
    const send = vi.fn(async (_url: URL, _init: RequestInit) => response([
      { type: 'export', state: 'requesting' }, { type: 'export', state: 'waiting' },
      { type: 'download', received: 24, total: 48 }, { type: 'progress', done: 1, total: 1 },
      { type: 'outcome', outcome: { ok: true, value: result, reusedExportAt: 1_700_000_000_000 } },
    ]))
    stubFetch(send)
    const progress = vi.fn()
    expect((await importAccount('project', new AbortController().signal, progress)).reusedExportAt).toBe(1_700_000_000_000)
    expect(progress.mock.calls).toEqual([
      [{ type: 'export', state: 'requesting' }], [{ type: 'export', state: 'waiting' }],
      [{ type: 'download', received: 24, total: 48 }], [{ type: 'progress', done: 1, total: 1 }],
    ])
    const [, init] = send.mock.calls[0] as unknown as [URL, RequestInit]
    expect(requestBody(init)).toMatchObject({ workspaceId: 'project', client: { locale: navigator.language } })
  })

  it.each([
    [{ type: 'progress', done: 2, total: 1 }],
    [{ type: 'progress', done: 1, total: 2 }, { type: 'progress', done: 0, total: 2 }],
    [{ type: 'outcome', outcome: { ok: true, value: result } }, { type: 'progress', done: 1, total: 1 }],
    [{ type: 'outcome', outcome: { ok: true, value: {} } }],
    [],
  ])('rejects invalid progress or missing terminal acknowledgement', async (...lines) => {
    stubFetch(vi.fn(async () => response(lines)))
    await expect(uploadArchive(zip, 'project', new AbortController().signal, vi.fn())).rejects.toThrow()
  })

  it('keeps the Host failure message and cancels a malformed stream', async () => {
    stubFetch(vi.fn(async () => response([{ type: 'outcome', outcome: {
      ok: false, error: { reason: 'busy', message: 'Another import is running.' },
    } }])))
    await expect(uploadArchive(zip, 'project', new AbortController().signal, vi.fn())).rejects.toThrow('Another import is running.')
    const cancelled = vi.fn()
    stubFetch(vi.fn(async () => new Response(new ReadableStream({
      start(controller) { controller.enqueue(encode.encode('invalid json\n')) },
      cancel: cancelled,
    }), { headers: { 'content-type': 'application/x-ndjson' } })))
    await expect(uploadArchive(zip, 'project', new AbortController().signal, vi.fn())).rejects.toThrow()
    expect(cancelled).toHaveBeenCalledOnce()
  })

  it('cancels an open stream when the dialog closes', async () => {
    const cancelled = vi.fn()
    stubFetch(vi.fn(async () => new Response(new ReadableStream({
      start(controller) { controller.enqueue(encode.encode('{"type":"progress","done":0,"total":1}\n')) },
      cancel: cancelled,
    }), { headers: { 'content-type': 'application/x-ndjson' } })))
    const controller = new AbortController()
    const progress = vi.fn(() =>{  controller.abort() })
    await expect(uploadArchive(zip, 'project', controller.signal, progress)).rejects.toMatchObject({ name: 'AbortError' })
    expect(cancelled).toHaveBeenCalledOnce()
  })
})
