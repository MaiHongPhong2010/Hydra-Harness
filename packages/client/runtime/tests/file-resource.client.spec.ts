import { afterEach, expect, it, vi } from 'vitest'
import { fileResourceProvider, sessionFileAddress } from '../src/client/workspaces/file-resource.ts'

const hostHeaders = { 'content-type': 'application/x-ndjson' }
const first = { ok: true, value: { absolutePath: '/project/a #?.txt', version: 'v1', bytes: 3 } }
const absent = { ok: false, error: { code: 'workspace-file/not-found', message: 'Missing.', details: {} } }
const encode = (value: string): Uint8Array<ArrayBuffer> => new TextEncoder().encode(value)

afterEach(() => { vi.useRealTimers() })

it('observes a scoped file, including version changes and removal', async () => {
  let outlet: ReadableStreamDefaultController<Uint8Array> | undefined
  const cancel = vi.fn()
  const body = new ReadableStream<Uint8Array>({ start: (controller) => { outlet = controller }, cancel })
  const request = vi.fn<typeof fetch>().mockResolvedValue(new Response(body, { headers: hostHeaders }))
  const session = 'parent with #'
  const address = sessionFileAddress(session, '/project/a #?.txt')
  expect(address).toBe('dsh-resource://file/session/parent%20with%20%23//project/a%20%23%3F.txt')
  const signal = new AbortController().signal
  const source = fileResourceProvider(request).open(address, { signal })[Symbol.asyncIterator]()
  const firstLine = `${JSON.stringify(first)}\n`
  outlet?.enqueue(encode(firstLine.slice(0, 15)))
  outlet?.enqueue(encode(`${firstLine.slice(15)}${JSON.stringify(absent)}\n`))
  expect(await source.next()).toMatchObject({ done: false, value: first })
  expect(await source.next()).toMatchObject({ done: false, value: absent })
  const next = { ok: true, value: { ...first.value, version: 'v2', bytes: 6 } }
  outlet?.enqueue(encode(`${JSON.stringify(next)}\n`))
  expect(await source.next()).toMatchObject({ done: false, value: next })
  expect(request).toHaveBeenCalledWith('api/workspace-files.follow?sessionId=parent+with+%23&path=%2Fproject%2Fa+%23%3F.txt', expect.objectContaining({ signal, credentials: 'same-origin', redirect: 'error' }))
  await source.return?.()
  expect(cancel).toHaveBeenCalledOnce()
  expect(body.locked).toBe(false)
})

it('preserves Windows drive paths and never borrows a Session for absolute-scope addresses', async () => {
  expect(sessionFileAddress('s', 'C:\\Work Box\\overview.txt')).toBe('dsh-resource://file/session/s/C:/Work%20Box/overview.txt')
  expect(sessionFileAddress('s', './reports/report.md')).toBe('dsh-resource://file/session/s/reports/report.md')
  const request = vi.fn<typeof fetch>()
  const provider = fileResourceProvider(request)
  const signal = new AbortController().signal
  for (const [address, code] of [
    ['dsh-resource://file/absolute/C:/a.txt', 'workspace-file/unknown-workspace'],
    ['dsh-resource://file/session/s/%not-encoded', 'workspace-file/unsupported-address'],
    ['dsh-resource://file/session/s', 'workspace-file/unsupported-address'],
    ['DSH-RESOURCE://file/session/s/a', 'workspace-file/unsupported-address'],
  ]) {
    const stream = provider.open(address!, { signal })[Symbol.asyncIterator]()
    expect(await stream.next()).toMatchObject({ value: { ok: false, error: { code } } })
    expect((await stream.next()).done).toBe(true)
  }
  expect(request).not.toHaveBeenCalled()
})

it('reports an older Host once and closes an unexpected reply body', async () => {
  const cancel = vi.fn()
  const body = new ReadableStream<Uint8Array>({ cancel })
  const request = vi.fn<typeof fetch>().mockResolvedValue(new Response(body, { status: 404 }))
  const stream = fileResourceProvider(request).open('dsh-resource://file/session/s/a', {
    signal: new AbortController().signal,
  })[Symbol.asyncIterator]()
  expect(await stream.next()).toMatchObject({ value: { ok: false, error: { code: 'workspace-file/unavailable' } } })
  expect((await stream.next()).done).toBe(true)
  expect(request).toHaveBeenCalledOnce()
  expect(cancel).toHaveBeenCalledOnce()
})

it('ends an authorized stream after the Host revokes its Session scope', async () => {
  const refused = { ok: false, error: { code: 'workspace-file/unknown-workspace', message: 'Unavailable.', details: {} } }
  const cancel = vi.fn()
  const body = new ReadableStream<Uint8Array>({
    start: (controller) => { controller.enqueue(encode(`${JSON.stringify(first)}\n${JSON.stringify(refused)}\n`)) },
    cancel,
  })
  const request = vi.fn<typeof fetch>().mockResolvedValue(new Response(body, { headers: hostHeaders }))
  const stream = fileResourceProvider(request).open('dsh-resource://file/session/s/a', {
    signal: new AbortController().signal,
  })[Symbol.asyncIterator]()
  expect(await stream.next()).toMatchObject({ value: first })
  expect(await stream.next()).toMatchObject({ value: refused })
  expect((await stream.next()).done).toBe(true)
  expect(request).toHaveBeenCalledOnce()
  expect(cancel).toHaveBeenCalledOnce()
})

it('recovers across a truncated response and cancels a pending retry on release', async () => {
  vi.useFakeTimers()
  const abort = new AbortController()
  const request = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(new Response('{"ok":', { headers: hostHeaders }))
    .mockResolvedValueOnce(new Response(`${JSON.stringify(first)}\n`, { headers: hostHeaders }))
  const stream = fileResourceProvider(request).open('dsh-resource://file/session/s/a', { signal: abort.signal })[Symbol.asyncIterator]()
  expect(await stream.next()).toMatchObject({ value: { ok: false, error: { code: 'workspace-file/disconnected' } } })
  const recovered = stream.next()
  await vi.advanceTimersByTimeAsync(500)
  expect(await recovered).toMatchObject({ value: first })
  const closed = stream.next()
  abort.abort()
  expect((await closed).done).toBe(true)
  expect(request).toHaveBeenCalledTimes(2)
})
