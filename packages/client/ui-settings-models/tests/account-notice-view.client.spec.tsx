// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AccountNotice } from '../src/client/account-notices/controller.ts'
import { AccountNotices } from '../src/client/account-notices/AccountNotices.tsx'
import type { AccountNoticesProps } from '../src/client/account-notices/AccountNotices.tsx'
import { en } from '../src/client/account-notices/locales.ts'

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
