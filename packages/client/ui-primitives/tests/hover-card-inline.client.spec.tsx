// @vitest-environment jsdom
import { act, cleanup, fireEvent, render } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { HoverCard } from '../src/HoverCard.tsx'

afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.useRealTimers(); vi.unstubAllGlobals() })

describe('inline HoverCard', () => {
  it('fits its content above a low anchor and clamps the card to the viewport', () => {
    vi.useFakeTimers()
    vi.stubGlobal('innerWidth', 480)
    vi.stubGlobal('innerHeight', 800)
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(700)
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockReturnValue(700)
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(120)
    const view = render(<HoverCard inline fitContent openDelayMs={0} anchor={<span>anchor</span>} content={<span>body</span>} />)
    const anchor = view.getByText('anchor').parentElement
    if (anchor === null) throw new Error('Expected an anchor wrapper.')
    vi.spyOn(anchor, 'getBoundingClientRect').mockReturnValue({
      top: 600, bottom: 620, left: 450, right: 470, width: 20, height: 20, x: 450, y: 600, toJSON: () => ({}),
    })
    fireEvent.pointerEnter(anchor)
    act(() => { vi.advanceTimersByTime(0) })
    const card = view.getByText('body').parentElement
    expect(card?.style.left).toBe('352px')
    expect(card?.style.top).toBe('8px')
    expect(card?.style.maxWidth).toBe('300px')
    expect(card?.style.maxHeight).toBe('584px')
    expect(card?.style.width).toBe('')
  })

  it('opens on visible keyboard focus, dismisses on blur, and caps fixed inline width in a narrow viewport', () => {
    vi.stubGlobal('innerWidth', 240)
    const view = render(<HoverCard inline anchor={<button>anchor</button>} content={<span>body</span>} />)
    const anchor = view.getByRole('button')
    vi.spyOn(anchor, 'matches').mockReturnValue(true)
    fireEvent.focus(anchor)
    const card = view.getByText('body').parentElement
    expect(card?.style.width).toBe('224px')
    fireEvent.blur(anchor, { relatedTarget: document.body })
    expect(view.queryByText('body')).toBeNull()
  })
})
