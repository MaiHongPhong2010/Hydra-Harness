// @vitest-environment jsdom
/** Declared-file cards and coordinate-authorized, abortable native gestures. */
import { cleanup, fireEvent, render, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { makeTranslate, useEmptyResource } from '@hydraharness/harness-client-test-runtime'
import { Deliverables, type DeliverablesProps } from '../src/client/Deliverables.tsx'
import { createPresentedOpenController } from '../src/client/present-open.ts'
import { en } from '../src/client/locales.ts'
import { isPresentedData, isPresentedFile, isPresentedHost, presentedFileUrl } from '../src/presented.ts'

afterEach(() => { cleanup(); vi.unstubAllGlobals() })

const host = { name: 'Serving desktop', available: true, fileManager: 'explorer' as const }
const t = makeTranslate(en)

function props(): DeliverablesProps {
  return {
    sessionId: 'viewed-fork' as DeliverablesProps['sessionId'],
    matched: { produced: ['source.ts'], presented: Array.from({ length: 5 }, (_, index) => ({
      path: `/reports/report-${index}.pdf`, description: `Result ${index}`, seq: 15, index,
    })) },
    openFile: vi.fn(), t, isLoopback: false, useResource: useEmptyResource,
    useHostDescription: selector => selector(undefined),
    usePresented: selector => selector({ host, requests: {} }),
    loadPresentedHost: vi.fn(async () => {}), openPresented: vi.fn(async () => {}),
    readTextPage: vi.fn<DeliverablesProps['readTextPage']>().mockResolvedValue({ ok: false, failure: 'unavailable' }),
  }
}

describe('presented-file cards', () => {
  it('checks hovered resources without reporting unrelated failures and keeps focus within a card', () => {
    const input = props()
    input.useResource = () => ({ status: 'failed', value: undefined,
      failure: { code: 'gateway/offline', message: 'Host unavailable', details: {} } })
    const view = render(<Deliverables {...input} />)
    const open = view.getByRole('button', { name: 'Open /reports/report-0.pdf' })
    const card = open.closest('[data-presented-files-row] > div')!
    fireEvent.pointerEnter(card)
    expect(view.queryByText('This file is no longer at its original location.')).toBeNull()
    fireEvent.pointerLeave(card)
    fireEvent.focus(open)
    const reveal = view.getByRole('button', { name: 'Show /reports/report-0.pdf in folder' })
    fireEvent.blur(open, { relatedTarget: reveal })
    expect(view.queryByText('This file is no longer at its original location.')).toBeNull()
  })

  it('distinguishes revealing and completed desktop gestures', () => {
    const input = props()
    const url = presentedFileUrl(input.sessionId, 15, 0)
    const view = render(<Deliverables {...input} usePresented={selector => selector({ host, requests: { [url]: 'revealing' } })} />)
    expect(view.getByText('Showing…')).toBeTruthy()
    view.rerender(<Deliverables {...input} usePresented={selector => selector({ host, requests: { [url]: 'opened' } })} />)
    expect(view.getByText('Sent to the desktop.')).toBeTruthy()
    view.rerender(<Deliverables {...input} usePresented={selector => selector({ host, requests: { [url]: 'revealed' } })} />)
    expect(view.getByText('Sent to the file manager.')).toBeTruthy()
  })
  it('opens a text preview independently of desktop availability and releases it on close', async () => {
    const input = props()
    input.matched = { produced: [], presented: [{ path: 'result.txt', seq: 15, index: 0 }] }
    input.useResource = (() => ({ status: 'live', value: { absolutePath: '/work/result.txt', version: 'v1' },
      failure: undefined })) as DeliverablesProps['useResource']
    input.readTextPage = vi.fn<DeliverablesProps['readTextPage']>().mockResolvedValue({ ok: true, value: {
      absolutePath: '/work/result.txt', version: 'v1', offset: 1, lines: 1, text: 'File contents', eof: true,
    } })
    const view = render(<Deliverables {...input}
      usePresented={selector => selector({ host: { ...host, available: false }, requests: {} })} />)
    fireEvent.click(view.getByRole('button', { name: 'Preview text of result.txt' }))
    await waitFor(() => { expect(view.getByText('File contents')).toBeTruthy() })
    expect(input.openPresented).not.toHaveBeenCalled()
    fireEvent.click(view.getByRole('button', { name: 'Preview text of result.txt' }))
    expect(view.queryByText('File contents')).toBeNull()
    expect(vi.mocked(input.readTextPage).mock.calls[0]?.[4].aborted).toBe(true)
  })

  it('checks the focused file in the viewed session and shows a missing-file update', () => {
    const input = props()
    const useResource = vi.fn((_address: string) => ({
      status: 'failed' as const, value: undefined,
      failure: { code: 'workspace-file/not-found', message: 'private', details: {} },
    }))
    const view = render(<Deliverables {...input} useResource={useResource} />)
    expect(useResource).not.toHaveBeenCalled()
    const open = view.getByRole('button', { name: 'Open /reports/report-0.pdf' })
    fireEvent.focus(open)
    expect(useResource).toHaveBeenLastCalledWith('dsh-resource://file/session/viewed-fork//reports/report-0.pdf')
    expect(view.getByText('This file is no longer at its original location.')).toBeTruthy()
    expect(view.queryByText('private')).toBeNull()
    fireEvent.blur(open)
    expect(view.queryByText('This file is no longer at its original location.')).toBeNull()
  })

  it('retains the mutation row, expands declarations, and opens only persisted coordinates', () => {
    const input = props()
    const view = render(<Deliverables {...input} />)
    expect(view.getByText('Produced')).toBeTruthy()
    expect(view.getByRole('button', { name: 'Open source.ts' })).toBeTruthy()
    expect(view.getByText('Opens on Serving desktop')).toBeTruthy()
    expect(view.getByText('Result 0')).toBeTruthy()
    expect(view.queryByText('report-4.pdf')).toBeNull()
    fireEvent.click(view.getByRole('button', { name: 'Show all 5 files' }))
    expect(view.getByText('report-4.pdf')).toBeTruthy()
    fireEvent.click(view.getByRole('button', { name: 'Open /reports/report-4.pdf' }))
    expect(input.openPresented).toHaveBeenCalledWith('viewed-fork', 15, 4, 'open')
    fireEvent.click(view.getByRole('button', { name: 'Show /reports/report-4.pdf in folder' }))
    expect(input.openPresented).toHaveBeenLastCalledWith('viewed-fork', 15, 4, 'reveal')
    expect(input.openFile).not.toHaveBeenCalled()
    fireEvent.click(view.getByRole('button', { name: 'Show fewer files' }))
    expect(view.queryByText('report-4.pdf')).toBeNull()
  })

  it('shows retry, unavailable, pending and failure states without exposing response text', () => {
    const input = props()
    const view = render(<Deliverables {...input} usePresented={selector => selector({ host: null, requests: {} })} />)
    expect(input.loadPresentedHost).toHaveBeenCalledOnce()
    expect(view.getByText('Checking desktop availability…')).toBeTruthy()
    view.rerender(<Deliverables {...input} usePresented={selector => selector({ host: 'error', requests: {} })} />)
    fireEvent.click(view.getByRole('button', { name: 'Retry' }))
    expect(input.loadPresentedHost).toHaveBeenCalledTimes(2)
    view.rerender(<Deliverables {...input} usePresented={selector => selector({
      host: { ...host, available: false, fileManager: null }, requests: {},
    })} />)
    expect(view.getByText('Desktop opening is unavailable on Serving desktop.')).toBeTruthy()
    const open = view.getByRole('button', { name: 'Open /reports/report-0.pdf' }) as HTMLButtonElement
    expect(open.disabled).toBe(true)
    expect(view.queryByRole('button', { name: 'Show /reports/report-0.pdf in folder' })).toBeNull()
    const url = presentedFileUrl(input.sessionId, 15, 0)
    view.rerender(<Deliverables {...input} usePresented={selector => selector({ host, requests: { [url]: 'opening' } })} />)
    expect((view.getByRole('button', { name: 'Open /reports/report-0.pdf' }) as HTMLButtonElement).disabled).toBe(true)
    expect(view.getByText('Opening…')).toBeTruthy()
    view.rerender(<Deliverables {...input} usePresented={selector => selector({ host, requests: { [url]: 'error' } })} />)
    expect(view.getByText('Could not open this file. Try again.')).toBeTruthy()
    expect((view.getByRole('button', { name: 'Open /reports/report-0.pdf' }) as HTMLButtonElement).disabled).toBe(false)
  })
})

describe('native delivery transport', () => {
  it('rejects failed host metadata and ignores late successful responses after reset', async () => {
    let finishHost!: (response: Response) => void
    let finishOpen!: (response: Response) => void
    const send = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(new Response(null, { status: 503 }))
      .mockImplementationOnce(() => new Promise((resolve) => { finishHost = resolve }))
      .mockImplementationOnce(() => new Promise((resolve) => { finishOpen = resolve }))
    vi.stubGlobal('fetch', send)
    const controller = createPresentedOpenController()
    await controller.loadHost()
    expect(controller.state.getSnapshot().host).toBe('error')
    const hostRequest = controller.loadHost()
    controller.reset()
    finishHost(Response.json(host))
    await hostRequest
    expect(controller.state.getSnapshot().host).toBeNull()
    const openRequest = controller.open('s', 1, 0, 'open')
    controller.reset()
    finishOpen(new Response(null, { status: 204 }))
    await openRequest
    expect(controller.state.getSnapshot().requests).toEqual({})
    await controller.dispose()
  })
  it('validates persisted data and desktop metadata', () => {
    expect(isPresentedData({ turn: 1, callId: 'call', files: [] })).toBe(true)
    for (const invalid of [null, [], { turn: 1.5, callId: 'call', files: [] }, { turn: 1, callId: '', files: [] }]) {
      expect(isPresentedData(invalid)).toBe(false)
    }
    expect(isPresentedFile({ path: '/x', description: 'Report' })).toBe(true)
    for (const invalid of [null, [], { path: ' ' }, { path: '/x', description: 2 }]) expect(isPresentedFile(invalid)).toBe(false)
    expect(isPresentedHost(host)).toBe(true)
    for (const invalid of [null, [], { ...host, fileManager: 'browser' }, { ...host, available: 1 }]) {
      expect(isPresentedHost(invalid)).toBe(false)
    }
  })

  it('uses only durable coordinates and acknowledges desktop completion', async () => {
    const send = vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json(host)).mockResolvedValue(new Response(null, { status: 204 }))
    vi.stubGlobal('fetch', send)
    const controller = createPresentedOpenController()
    const notified = vi.fn()
    const unsubscribe = controller.state.subscribe(notified)
    await controller.loadHost()
    expect(controller.state.getSnapshot().host).toEqual(host)
    await controller.open('fork with space', 12, 3, 'reveal')
    const [url, init] = send.mock.calls[1] ?? []
    expect(url).toBe('api/present.open?sessionId=fork+with+space&seq=12&index=3&action=reveal')
    expect(init).toMatchObject({ method: 'POST', credentials: 'same-origin', mode: 'same-origin', redirect: 'error' })
    expect(init?.body).toBeUndefined()
    expect(controller.state.getSnapshot().requests[presentedFileUrl('fork with space', 12, 3)]).toBe('revealed')
    expect(notified).toHaveBeenCalled()
    unsubscribe()
    await controller.dispose()
  })

  it('deduplicates pending gestures and aborts them on reconnect and disposal', async () => {
    const signals: AbortSignal[] = []
    const send = vi.fn<typeof fetch>().mockImplementation((_url, init) => new Promise((_resolve, reject) => {
      const signal = init?.signal as AbortSignal
      signals.push(signal)
      signal.addEventListener('abort', () => { reject(new Error('aborted')) })
    }))
    vi.stubGlobal('fetch', send)
    const controller = createPresentedOpenController()
    const first = controller.open('s', 2, 0, 'open')
    expect(controller.open('s', 2, 0, 'reveal')).toBe(first)
    expect(send).toHaveBeenCalledTimes(1)
    controller.reset()
    await first
    expect(signals[0]?.aborted).toBe(true)
    expect(controller.state.getSnapshot()).toEqual({ host: null, requests: {} })
    const second = controller.loadHost()
    await controller.dispose()
    await second
    expect(signals[1]?.aborted).toBe(true)
    await controller.open('s', 2, 0, 'open')
    expect(send).toHaveBeenCalledTimes(2)
  })

  it('keeps failure responses private and allows an explicit retry', async () => {
    const send = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json({ private: '/host/secret' }))
      .mockResolvedValueOnce(new Response('/host/secret', { status: 500 }))
      .mockResolvedValueOnce(new Response(null, { status: 204 }))
    vi.stubGlobal('fetch', send)
    const controller = createPresentedOpenController()
    await controller.loadHost()
    expect(controller.state.getSnapshot().host).toBe('error')
    await controller.open('s', 2, 0, 'open')
    expect(controller.state.getSnapshot().requests[presentedFileUrl('s', 2, 0)]).toBe('error')
    expect(JSON.stringify(controller.state.getSnapshot())).not.toContain('secret')
    await controller.open('s', 2, 0, 'open')
    expect(controller.state.getSnapshot().requests[presentedFileUrl('s', 2, 0)]).toBe('opened')
    await controller.dispose()
  })
})
