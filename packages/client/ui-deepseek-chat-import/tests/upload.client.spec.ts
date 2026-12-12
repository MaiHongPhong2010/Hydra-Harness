// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { uploadArchive } from '../src/client/api.ts'

class FakeXHR {
  static current: FakeXHR
  upload = { onprogress: null as ((event: ProgressEvent) => void) | null }
  readyState = 0
  status = 200
  responseText = ''
  onreadystatechange: (() => void) | null = null
  onprogress: (() => void) | null = null
  onload: (() => void) | null = null
  onerror: (() => void) | null = null
  onabort: (() => void) | null = null
  method = ''
  url = ''
  body: unknown
  aborted = false
  headers = new Map<string, string>()

  constructor() { FakeXHR.current = this }
  open(method: string, url: string): void { this.method = method; this.url = url }
  setRequestHeader(key: string, value: string): void { this.headers.set(key, value) }
  getResponseHeader(): string { return 'application/x-ndjson' }
  send(body: unknown): void { this.body = body }
  abort(): void { this.aborted = true; this.onabort?.() }
  respond(status = 200): void { this.status = status; this.readyState = 2; this.onreadystatechange?.() }
  text(value: string): void { this.responseText += value; this.onprogress?.() }
  finish(): void { this.onload?.() }
}

const result = {
  workspaceId: 'workspace', workspacePath: '/project', sessionIds: ['imported'], conversationCount: 1,
  omittedByLimit: 0, skipped: [],
}
const zip = new File(['archive'], 'deepseek.zip', { type: 'application/zip' })

beforeEach(() => {
  vi.stubGlobal('XMLHttpRequest', FakeXHR)
  vi.stubGlobal('__HYDRA_TRANSPORT__', undefined)
})
afterEach(() => { vi.unstubAllGlobals() })

describe('browser archive upload progress', () => {
  it('reports measured upload bytes and parses streamed NDJSON through the shared reader', async () => {
    const progress = vi.fn()
    const pending = uploadArchive(zip, 'workspace', new AbortController().signal, progress)
    const xhr = FakeXHR.current
    expect(xhr.method).toBe('POST')
    expect(new URL(xhr.url).searchParams.get('workspaceId')).toBe('workspace')
    expect(xhr.body).toBe(zip)
    xhr.upload.onprogress?.(new ProgressEvent('progress', { loaded: 3, total: 7, lengthComputable: true }))
    xhr.respond()
    xhr.text('{"type":"progress","done":0,"total":1}\n')
    xhr.text(JSON.stringify({ type: 'outcome', outcome: { ok: true, value: result } }) + '\n')
    xhr.finish()
    expect(await pending).toEqual(result)
    expect(progress.mock.calls).toEqual([
      [{ type: 'upload', sent: 3, total: 7 }], [{ type: 'progress', done: 0, total: 1 }],
    ])
    expect(xhr.aborted).toBe(false)
  })

  it('aborts the browser upload before response headers when cancelled', async () => {
    const controller = new AbortController()
    const pending = uploadArchive(zip, 'workspace', controller.signal, vi.fn())
    controller.abort()
    await expect(pending).rejects.toMatchObject({ name: 'AbortError' })
    expect(FakeXHR.current.aborted).toBe(true)
  })

  it('aborts a streamed response at the first invalid protocol line', async () => {
    const pending = uploadArchive(zip, 'workspace', new AbortController().signal, vi.fn())
    const xhr = FakeXHR.current
    xhr.respond()
    xhr.text('{"type":"unknown"}\n')
    await expect(pending).rejects.toThrow('invalid import stream')
    expect(xhr.aborted).toBe(true)
  })

  it('preserves a split surrogate pair in incremental response text', async () => {
    const pending = uploadArchive(zip, 'workspace', new AbortController().signal, vi.fn())
    const xhr = FakeXHR.current
    xhr.respond()
    const text = JSON.stringify({ type: 'outcome', outcome: { ok: true, value: { ...result, workspacePath: '/project/📁' } } })
    const split = text.indexOf('📁') + 1
    xhr.text(text.slice(0, split))
    xhr.text(text.slice(split) + '\n')
    xhr.finish()
    expect((await pending).workspacePath).toBe('/project/📁')
  })

  it('rejects a failed HTTP response and releases its upload owner', async () => {
    const pending = uploadArchive(zip, 'workspace', new AbortController().signal, vi.fn())
    const xhr = FakeXHR.current
    xhr.respond(429)
    await expect(pending).rejects.toThrow('429')
    expect(xhr.aborted).toBe(true)
  })
})
