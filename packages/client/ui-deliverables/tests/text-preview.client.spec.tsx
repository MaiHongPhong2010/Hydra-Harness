// @vitest-environment jsdom
/** Session-scoped plain-text pages, cancellation and metadata freshness in declared-file previews. */
import { act, cleanup, fireEvent, render, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { makeTranslate } from '@hydraharness/harness-client-test-runtime'
import { TextPreview } from '../src/client/TextPreview.tsx'
import type { DeliverablesProps } from '../src/client/Deliverables.tsx'
import { readTextPage, type ReadTextPage, type TextPage, type TextPageResult } from '../src/client/text-preview.ts'
import { en } from '../src/client/locales.ts'

afterEach(() => { cleanup(); vi.unstubAllGlobals() })

const t = makeTranslate(en)
function page(offset = 1, version = 'v1'): TextPage {
  return { absolutePath: '/work/result.txt', version, bytes: 5000, offset,
    text: '<script>alert("source text")</script>', lines: offset === 1 ? 200 : 1, eof: offset !== 1 }
}

function resource(version = 'v1'): DeliverablesProps['useResource'] {
  return (() => ({ status: 'live', value: { absolutePath: '/work/result.txt', version, bytes: 5000 }, failure: undefined })) as DeliverablesProps['useResource']
}

describe('declared text preview', () => {
  it('keeps loading and unavailable resource states distinct without reading a page', () => {
    const read = vi.fn<ReadTextPage>()
    const loading: DeliverablesProps['useResource'] = () => ({ status: 'loading', value: undefined, failure: undefined })
    const unavailable: DeliverablesProps['useResource'] = () => ({ status: 'failed', value: undefined,
      failure: { code: 'gateway/offline', message: 'Host unavailable', details: {} } })
    const view = render(<TextPreview sessionId="s" path="result.txt" readTextPage={read} useResource={loading} t={t} />)
    expect(view.getByText('Loading text…')).toBeTruthy()
    view.rerender(<TextPreview sessionId="s" path="result.txt" readTextPage={read} useResource={unavailable} t={t} />)
    expect(view.getByText('Text preview is unavailable on this host.')).toBeTruthy()
    expect(read).not.toHaveBeenCalled()
  })

  it('does not replace a mounted preview with an obsolete request rejection', async () => {
    let reject!: (reason: Error) => void
    const read = vi.fn<ReadTextPage>()
      .mockImplementationOnce(() => new Promise((_resolve, fail) => { reject = fail }))
      .mockResolvedValueOnce({ ok: true, value: { ...page(1, 'v2'), text: 'Current result' } })
    const view = render(<TextPreview sessionId="s" path="result.txt" readTextPage={read} useResource={resource()} t={t} />)
    view.rerender(<TextPreview sessionId="s" path="result.txt" readTextPage={read} useResource={resource('v2')} t={t} />)
    await waitFor(() => { expect(view.getByText('Current result')).toBeTruthy() })
    await act(async () => { reject(new Error('Obsolete failure')) })
    expect(view.getByText('Current result')).toBeTruthy()
    expect(view.queryByText('Text preview is unavailable on this host.')).toBeNull()
  })
  it('shows exact source text and navigates pages using the viewed Session', async () => {
    const read = vi.fn<ReadTextPage>().mockImplementation(async (_session, _path, offset) => ({ ok: true, value: page(offset) }))
    const useResource = vi.fn(resource()) as DeliverablesProps['useResource']
    const view = render(<TextPreview sessionId="viewed-fork" path="result.txt" readTextPage={read} useResource={useResource} t={t} />)
    await waitFor(() => { expect(view.getByText('Lines 1–200')).toBeTruthy() })
    expect(view.getByText('<script>alert("source text")</script>').tagName).toBe('PRE')
    expect(view.container.querySelector('script')).toBeNull()
    expect(useResource).toHaveBeenCalledWith('dsh-resource://file/session/viewed-fork/result.txt')
    expect(read).toHaveBeenCalledWith('viewed-fork', 'result.txt', 1, 200, expect.any(AbortSignal))
    expect((view.getByRole('button', { name: 'Previous page' }) as HTMLButtonElement).disabled).toBe(true)
    fireEvent.click(view.getByRole('button', { name: 'Next page' }))
    await waitFor(() => { expect(view.getByText('Lines 201–201')).toBeTruthy() })
    expect((view.getByRole('button', { name: 'Next page' }) as HTMLButtonElement).disabled).toBe(true)
    fireEvent.click(view.getByRole('button', { name: 'Previous page' }))
    await waitFor(() => { expect(view.getByText('Lines 1–200')).toBeTruthy() })
    fireEvent.click(view.getByRole('button', { name: 'Refresh' }))
    await waitFor(() => { expect(read).toHaveBeenCalledTimes(4) })
  })

  it('aborts an obsolete page and restarts at the first line when the file version changes', async () => {
    let resolvePage: ((result: TextPageResult) => void) | undefined
    const read = vi.fn<ReadTextPage>()
      .mockResolvedValueOnce({ ok: true, value: page() })
      .mockImplementationOnce(() => new Promise((resolve) => { resolvePage = resolve }))
      .mockResolvedValueOnce({ ok: true, value: { ...page(1, 'v2'), text: 'Updated file' } })
    const view = render(<TextPreview sessionId="s" path="result.txt" readTextPage={read} useResource={resource()} t={t} />)
    await waitFor(() => { expect(view.getByText('Lines 1–200')).toBeTruthy() })
    fireEvent.click(view.getByRole('button', { name: 'Next page' }))
    await waitFor(() => { expect(read).toHaveBeenCalledTimes(2) })
    const oldSignal = read.mock.calls[1]?.[4]
    view.rerender(<TextPreview sessionId="s" path="result.txt" readTextPage={read} useResource={resource('v2')} t={t} />)
    expect(oldSignal?.aborted).toBe(true)
    await waitFor(() => { expect(view.getByText('Updated file')).toBeTruthy() })
    expect(read.mock.calls[2]?.slice(0, 4)).toEqual(['s', 'result.txt', 1, 200])
    await act(async () => { resolvePage?.({ ok: true, value: { ...page(201), text: 'Obsolete page' } }) })
    expect(view.queryByText('Obsolete page')).toBeNull()
    view.unmount()
    expect(read.mock.calls[2]?.[4].aborted).toBe(true)
  })

  it('refreshes the first page when a navigated response belongs to a newer file', async () => {
    const read = vi.fn<ReadTextPage>()
      .mockResolvedValueOnce({ ok: true, value: page() })
      .mockResolvedValueOnce({ ok: true, value: { ...page(201, 'v2'), text: 'Changed page' } })
      .mockResolvedValueOnce({ ok: true, value: { ...page(1, 'v2'), text: 'New first page' } })
    const view = render(<TextPreview sessionId="s" path="result.txt" readTextPage={read} useResource={resource()} t={t} />)
    await waitFor(() => { expect(view.getByText('Lines 1–200')).toBeTruthy() })
    fireEvent.click(view.getByRole('button', { name: 'Next page' }))
    await waitFor(() => { expect(view.getByText('New first page')).toBeTruthy() })
    expect(read.mock.calls.map(call => call[2])).toEqual([1, 201, 1])
    expect(view.queryByText('Changed page')).toBeNull()
  })

  it('starts a different addressed file at its first page and cancels the old request', async () => {
    const read = vi.fn<ReadTextPage>().mockImplementation(async (_session, path, offset) => ({ ok: true,
      value: { ...page(offset), absolutePath: `/work/${path}`, text: path } }))
    const view = render(<TextPreview sessionId="s" path="first.txt" readTextPage={read} useResource={resource()} t={t} />)
    await waitFor(() => { expect(view.getByText('first.txt')).toBeTruthy() })
    fireEvent.click(view.getByRole('button', { name: 'Next page' }))
    await waitFor(() => { expect(view.getByText('Lines 201–201')).toBeTruthy() })
    view.rerender(<TextPreview sessionId="other" path="second.txt" readTextPage={read} useResource={resource()} t={t} />)
    await waitFor(() => { expect(view.getByText('second.txt')).toBeTruthy() })
    expect(read.mock.calls[1]?.[4].aborted).toBe(true)
    expect(read.mock.calls[2]?.slice(0, 4)).toEqual(['other', 'second.txt', 1, 200])
  })

  it('shows resource and page failures safely and permits an explicit retry', async () => {
    const read = vi.fn<ReadTextPage>()
      .mockResolvedValueOnce({ ok: false, failure: 'notText' })
      .mockRejectedValueOnce(new Error('Private host path'))
      .mockResolvedValueOnce({ ok: true, value: { ...page(), text: '', lines: 0, eof: true } })
    const missing = (() => ({ status: 'failed', value: undefined,
      failure: { code: 'workspace-file/not-found', message: 'Private host path', details: {} } })) as DeliverablesProps['useResource']
    const view = render(<TextPreview sessionId="s" path="result.txt" readTextPage={read} useResource={missing} t={t} />)
    expect(view.getByText('This file is no longer at its original location.')).toBeTruthy()
    expect(read).not.toHaveBeenCalled()
    view.rerender(<TextPreview sessionId="s" path="result.txt" readTextPage={read} useResource={resource()} t={t} />)
    await waitFor(() => { expect(view.getByText('This file cannot be previewed as text.')).toBeTruthy() })
    fireEvent.click(view.getByRole('button', { name: 'Refresh' }))
    await waitFor(() => { expect(view.getByText('Text preview is unavailable on this host.')).toBeTruthy() })
    expect(view.queryByText('Private host path')).toBeNull()
    fireEvent.click(view.getByRole('button', { name: 'Refresh' }))
    await waitFor(() => { expect(view.getByText('No lines on this page.')).toBeTruthy() })
    expect(view.container.querySelector('pre')).toBeNull()
  })
})

describe('text page transport', () => {
  it('encodes the viewed Session and reads a validated same-origin page', async () => {
    const send = vi.fn<typeof fetch>().mockResolvedValue(Response.json({ ok: true, value: page() }))
    vi.stubGlobal('fetch', send)
    const controller = new AbortController()
    expect(await readTextPage('fork with space', '/reports/a&b.txt', 1, 200, controller.signal))
      .toEqual({ ok: true, value: page() })
    expect(send).toHaveBeenCalledWith('api/workspace-files.read?sessionId=fork+with+space&path=%2Freports%2Fa%26b.txt&offset=1&limit=200',
      expect.objectContaining({ signal: controller.signal, credentials: 'same-origin', mode: 'same-origin', redirect: 'error', cache: 'no-store' }))
  })

  it('classifies typed refusals and rejects malformed or failed Host responses', async () => {
    const send = vi.fn<typeof fetch>()
    vi.stubGlobal('fetch', send)
    for (const [code, failure] of [['workspace-file/not-found', 'missing'], ['workspace-file/not-text', 'notText'],
      ['workspace-file/too-large', 'tooLarge'], ['private-refusal', 'unavailable']]) {
      send.mockResolvedValueOnce(Response.json({ ok: false, error: { code, message: 'Private path' } }))
      expect(await readTextPage('s', 'result.txt', 1, 200, new AbortController().signal)).toEqual({ ok: false, failure })
    }
    for (const value of [null, { ok: true, value: { ...page(), offset: 2 } }, { ok: true, value: { ...page(), lines: 201 } },
      { ok: true, value: { ...page(), lines: 0, text: 'Not an empty page', eof: true } },
      { ok: true, value: { ...page(), lines: 0, text: '', eof: false } },
      { ok: true, value: { ...page(), bytes: -1 } }]) {
      send.mockResolvedValueOnce(Response.json(value))
      expect(await readTextPage('s', 'result.txt', 1, 200, new AbortController().signal)).toEqual({ ok: false, failure: 'unavailable' })
    }
    send.mockResolvedValueOnce(new Response('Private path', { status: 501 }))
    expect(await readTextPage('s', 'result.txt', 1, 200, new AbortController().signal)).toEqual({ ok: false, failure: 'unavailable' })
  })
})
