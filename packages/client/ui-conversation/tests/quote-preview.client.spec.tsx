// @vitest-environment jsdom
import { act, cleanup, fireEvent, render } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { QuotedUserText } from '../src/client/chat/QuotedUserText.tsx'

afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.useRealTimers() })

function show(text: string) {
  const view = render(<QuotedUserText text={text} />)
  const preview = view.container.querySelector<HTMLElement>('[data-quote-preview]')
  if (preview === null) throw new Error('Expected a quote preview.')
  fireEvent.pointerEnter(preview)
  act(() => { vi.advanceTimersByTime(0) })
  return { view, preview }
}

describe('sent quote preview', () => {
  it('keeps the complete accessible literal text in an inert one-line preview without a layout read', () => {
    const scrollWidth = vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get')
    const clientWidth = vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get')
    const view = render(<QuotedUserText text={'<img> [link](https://example.com)\n- list @file /skill'} />)
    const preview = view.container.querySelector('[data-quote-preview]')
    expect(preview?.getAttribute('role')).toBeNull()
    expect(preview?.getAttribute('tabindex')).toBeNull()
    expect(preview?.getAttribute('title')).toBeNull()
    expect(preview?.querySelector('[data-quote-preview-text]')?.textContent)
      .toBe('<img> [link](https://example.com)\n- list @file /skill')
    expect(preview?.querySelector('img,a,ul,li,[data-ref-chip]')).toBeNull()
    expect(preview?.querySelector('svg')?.getAttribute('viewBox')).toBe('0 0 16 16')
    expect([...view.container.querySelectorAll('path')].map(path => path.getAttribute('fill')))
      .toEqual(['currentColor', 'currentColor'])
    expect(scrollWidth).not.toHaveBeenCalled()
    expect(clientWidth).not.toHaveBeenCalled()
    expect(document.querySelector('[data-quote-popover]')).toBeNull()
  })

  it('opens the complete literal popover for short and long excerpts without testing clipping', () => {
    vi.useFakeTimers()
    for (const text of ['short', '<b>long</b>\n> nested\n[link](https://example.com)\n'.repeat(40)]) {
      const { view } = show(text)
      const popover = document.querySelector('[data-quote-popover]')
      expect(popover?.textContent).toBe(text)
      expect(popover?.getAttribute('aria-hidden')).toBe('true')
      expect(popover?.querySelector('b,a,blockquote,[data-ref-chip]')).toBeNull()
      expect(view.container.contains(popover)).toBe(false)
      view.unmount()
    }
  })

  it('keeps the portal mounted while crossing the gap and selecting its text, then closes after leaving', () => {
    vi.useFakeTimers()
    const { preview } = show('full selectable excerpt')
    const wrapper = preview.parentElement
    const popover = document.querySelector('[data-quote-popover]')
    if (wrapper === null || popover === null) throw new Error('Expected a mounted quote card.')
    fireEvent.pointerLeave(wrapper)
    act(() => { vi.advanceTimersByTime(150) })
    fireEvent.pointerEnter(popover)
    fireEvent.pointerDown(popover)
    fireEvent.click(popover)
    act(() => { vi.advanceTimersByTime(400) })
    expect(document.querySelector('[data-quote-popover]')).not.toBeNull()
    fireEvent.pointerLeave(popover)
    act(() => { vi.advanceTimersByTime(200) })
    expect(document.querySelector('[data-quote-popover]')).toBeNull()
  })

  it('dismisses with Escape or an anchor activation without changing the quote text', () => {
    vi.useFakeTimers()
    const { preview } = show('unchanged')
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(document.querySelector('[data-quote-popover]')).toBeNull()
    fireEvent.pointerEnter(preview)
    act(() => { vi.advanceTimersByTime(0) })
    fireEvent.click(preview)
    expect(document.querySelector('[data-quote-popover]')).toBeNull()
    expect(preview.textContent).toBe('unchanged')
  })

  it('ignores touch entry', () => {
    vi.useFakeTimers()
    const view = render(<QuotedUserText text="touch excerpt" />)
    const preview = view.container.querySelector('[data-quote-preview]')
    if (preview === null) throw new Error('Expected a quote preview.')
    const enter = new Event('pointerover', { bubbles: true })
    Object.defineProperty(enter, 'pointerType', { value: 'touch' })
    fireEvent(preview, enter)
    act(() => { vi.advanceTimersByTime(1_000) })
    expect(document.querySelector('[data-quote-popover]')).toBeNull()
  })
})
