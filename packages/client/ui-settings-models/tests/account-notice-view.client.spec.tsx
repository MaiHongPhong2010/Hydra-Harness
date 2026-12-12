// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import * as React from 'react'
import type { AccountNotice } from '../src/client/account-notices/controller.ts'
import { AccountNotices } from '../src/client/account-notices/AccountNotices.tsx'
import type { AccountNoticesProps } from '../src/client/account-notices/AccountNotices.tsx'
import { en } from '../src/client/account-notices/locales.ts'

vi.mock('react', async (original) => {
  const react = await original<typeof import('react')>()
  return { ...react, useRef: vi.fn(react.useRef) }
})

let intersect: (entries: { isIntersecting: boolean }[]) => void
beforeEach(() => {
  vi.useFakeTimers()
  vi.stubGlobal('IntersectionObserver', class {
    constructor(callback: typeof intersect) { intersect = callback }
    observe(): void {}
    disconnect(): void {}
  })
  vi.stubGlobal('requestAnimationFrame', (run: FrameRequestCallback) => setTimeout(() => { run(0) }, 16))
  vi.stubGlobal('cancelAnimationFrame', clearTimeout)
  vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible')
})
afterEach(() => { cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks() })

const notice: AccountNotice = {
  id: 'visible-notice' as AccountNotice['id'], createdAt: '2026-12-11T00:00:00Z', displayUntil: null,
  title: 'Account update', body: 'A server-localized message.', actions: [
    { label: 'View account', style: 'primary', target: { type: 'app_route', name: 'account' } },
    { label: 'Later', style: 'secondary', target: { type: 'dismiss' } },
  ],
}
function props(): AccountNoticesProps {
  return {
    useNotices: select => select({ notices: [notice] }), settingsOpen: false,
    shown: vi.fn(), ctaClicked: vi.fn(), dismiss: vi.fn(), refresh: vi.fn(), openAccounts: vi.fn(),
    t: (key: string) => key in en ? en[key as keyof typeof en] : key,
  } as AccountNoticesProps
}

describe('account notification presentation', () => {
  it('does not observe a card whose element ref has been withdrawn before effects run', () => {
    const withdrawn = { current: null }
    Object.defineProperty(withdrawn, 'current', { get: () => null, set: () => {} })
    vi.mocked(React.useRef).mockReturnValueOnce(withdrawn)
    const listen = vi.spyOn(document, 'addEventListener')
    const p = props()
    render(<AccountNotices {...p} />)
    expect(listen.mock.calls.filter(call => call[0] === 'visibilitychange')).toEqual([])
    expect(p.shown).not.toHaveBeenCalled()
  })
  it('renders no card for an empty queue and localizes the remaining-card count', () => {
    const p = props()
    const view = render(<AccountNotices {...p} useNotices={select => select({ notices: [] })} />)
    expect(view.container.childElementCount).toBe(0)
    const translate = vi.fn(p.t)
    view.rerender(<AccountNotices {...p} t={translate} useNotices={select => select({ notices: [notice, { ...notice, id: 'second' as never }] })} />)
    expect(translate).toHaveBeenCalledWith('more', { count: 1 })
    fireEvent.click(view.getByRole('button', { name: 'Later' }))
    expect(p.dismiss).toHaveBeenCalledExactlyOnceWith(notice.id)
  })

  it('schedules distant expiration in timer-sized portions and reports expiration once', async () => {
    const p = props()
    const expiration = Date.now() + 2_147_483_747
    const expiring = { ...notice, displayUntil: new Date(expiration).toISOString(), actions: [] }
    const view = render(<AccountNotices {...p} useNotices={select => select({ notices: [expiring] })} />)
    expect(view.queryByRole('button', { name: 'View account' })).toBeNull()
    await act(async () => { await vi.advanceTimersByTimeAsync(2_147_483_647) })
    expect(p.shown).not.toHaveBeenCalled()
    await act(async () => { await vi.advanceTimersByTimeAsync(100) })
    expect(p.shown).toHaveBeenCalledExactlyOnceWith(notice.id)
  })

  it('does not report hidden or expired cards and cancels a pending painted-frame task on unmount', () => {
    const p = props()
    const view = render(<AccountNotices {...p} useNotices={select => select({ notices: [{ ...notice, displayUntil: 'unparseable' }] })} />)
    view.container.hidden = true
    intersect([{ isIntersecting: true }])
    act(() => { vi.advanceTimersByTime(17) })
    expect(p.shown).not.toHaveBeenCalled()
    view.container.hidden = false
    intersect([{ isIntersecting: true }])
    act(() => { vi.advanceTimersByTime(16) })
    view.container.hidden = true
    act(() => { vi.advanceTimersByTime(1) })
    expect(p.shown).not.toHaveBeenCalled()
    view.container.hidden = false
    intersect([{ isIntersecting: true }])
    act(() => { vi.advanceTimersByTime(16) })
    view.unmount()
    act(() => { vi.advanceTimersByTime(1) })
    expect(p.shown).not.toHaveBeenCalled()
    const expired = { ...notice, displayUntil: new Date(Date.now() - 1).toISOString() }
    render(<AccountNotices {...p} useNotices={select => select({ notices: [expired] })} />)
    expect(p.shown).toHaveBeenCalledOnce()
    intersect([{ isIntersecting: true }])
    act(() => { vi.advanceTimersByTime(17) })
    expect(p.shown).toHaveBeenCalledOnce()
  })

  it('rejects an unsupported action received in a notification payload', () => {
    const errors: string[] = []
    const handle = (event: ErrorEvent) => { errors.push(event.message); event.preventDefault() }
    window.addEventListener('error', handle)
    try {
      const payload = { ...notice, actions: [{ label: 'Unsupported', style: 'primary', target: { type: 'unknown' } }] }
      const incoming = JSON.parse(JSON.stringify(payload)) as AccountNotice
      const view = render(<AccountNotices {...props()} useNotices={select => select({ notices: [incoming] })} />)
      fireEvent.click(view.getByRole('button', { name: 'Unsupported' }))
      expect(new Set(errors)).toEqual(new Set(['Unsupported account notification target.']))
    } finally { window.removeEventListener('error', handle) }
  })

  it('reports once after a positioned, visible card has passed a painted frame', async () => {
    const p = props()
    const view = render(<AccountNotices {...p} />)
    expect(p.shown).not.toHaveBeenCalled()
    intersect([{ isIntersecting: true }])
    await act(async () => { await vi.advanceTimersByTimeAsync(17) })
    expect(p.shown).toHaveBeenCalledExactlyOnceWith(notice.id)
    view.rerender(<AccountNotices {...p} useNotices={select => select({ notices: [{ ...notice, title: 'Bản dịch' }] })} />)
    await act(async () => { await vi.advanceTimersByTimeAsync(100) })
    expect(p.shown).toHaveBeenCalledOnce()
  })

  it('reports a painted card behind an inert Settings overlay', async () => {
    const p = props()
    const view = render(<AccountNotices {...p} settingsOpen />)
    view.container.setAttribute('inert', '')
    intersect([{ isIntersecting: true }])
    await act(async () => { await vi.advanceTimersByTimeAsync(17) })
    expect(p.shown).toHaveBeenCalledExactlyOnceWith(notice.id)
    view.container.removeAttribute('inert')
    intersect([{ isIntersecting: true }])
    await act(async () => { await vi.advanceTimersByTimeAsync(17) })
    expect(p.shown).toHaveBeenCalledOnce()
  })

  it('waits for document visibility before reporting display', async () => {
    const visible = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden')
    const p = props()
    render(<AccountNotices {...p} />)
    intersect([{ isIntersecting: true }])
    await act(async () => { await vi.advanceTimersByTimeAsync(32) })
    expect(p.shown).not.toHaveBeenCalled()
    visible.mockReturnValue('visible')
    fireEvent(document, new Event('visibilitychange'))
    await act(async () => { await vi.advanceTimersByTimeAsync(17) })
    expect(p.shown).toHaveBeenCalledOnce()
  })

  it('routes the business CTA only to Accounts and retains the card', () => {
    const p = props()
    render(<AccountNotices {...p} />)
    fireEvent.click(screen.getByRole('button', { name: 'View account' }))
    expect(p.ctaClicked).toHaveBeenCalledWith(notice.id)
    expect(p.openAccounts).toHaveBeenCalledOnce()
    expect(p.dismiss).not.toHaveBeenCalled()
    expect(screen.getByRole('complementary', { name: notice.title })).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss notification' }))
    expect(p.dismiss).toHaveBeenCalledExactlyOnceWith(notice.id)
  })

  it('refreshes when Settings opens and cancels an unpresented frame on removal', async () => {
    const p = props()
    const view = render(<AccountNotices {...p} />)
    expect(p.refresh).not.toHaveBeenCalled()
    view.rerender(<AccountNotices {...p} settingsOpen />)
    expect(p.refresh).toHaveBeenCalledOnce()
    intersect([{ isIntersecting: true }])
    view.unmount()
    await vi.advanceTimersByTimeAsync(32)
    expect(p.shown).not.toHaveBeenCalled()
  })
})
