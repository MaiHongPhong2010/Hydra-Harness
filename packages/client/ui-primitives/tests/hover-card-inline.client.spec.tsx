// @vitest-environment jsdom
import { act, cleanup, fireEvent, render } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { HoverCard } from '../src/HoverCard.tsx'

afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.useRealTimers(); vi.unstubAllGlobals() })

describe('inline HoverCard', () => {
  it('ignores touch hover and repositions with its observed layout', () => {
    vi.useFakeTimers()
    vi.stubGlobal('PointerEvent', class extends MouseEvent {
      readonly pointerType: string
      constructor(type: string, init: PointerEventInit = {}) { super(type, init); this.pointerType = init.pointerType ?? '' }
    })
    const observers: { run: () => void; observe: ReturnType<typeof vi.fn>; disconnect: ReturnType<typeof vi.fn> }[] = []
    vi.stubGlobal('ResizeObserver', class {
      readonly observe = vi.fn()
      readonly disconnect = vi.fn()
      constructor(run: () => void) { observers.push({ run, observe: this.observe, disconnect: this.disconnect }) }
    })
    const view = render(<HoverCard inline openDelayMs={0} anchor={<button>anchor</button>} content={<span>body</span>} />)
    const anchor = view.getByRole('button')
    fireEvent.pointerEnter(anchor, { pointerType: 'touch' })
    act(() => { vi.advanceTimersByTime(1) })
    expect(view.queryByText('body')).toBeNull()
    fireEvent.pointerEnter(anchor, { pointerType: 'mouse' })
    act(() => { vi.advanceTimersByTime(1) })
    expect(view.getByText('body')).toBeTruthy()
    expect(observers.some(observer => observer.observe.mock.calls.length === 2)).toBe(true)
    for (const observer of observers) act(() => { observer.run() })
    view.unmount()
    expect(observers.every(observer => observer.disconnect.mock.calls.length === 1)).toBe(true)
  })

  it('dismisses by Escape and anchor click while keeping card clicks and internal focus active', () => {
    vi.useFakeTimers()
    const view = render(<HoverCard inline fitContent openDelayMs={0}
      anchor={<button>anchor</button>} content={<button>inside card</button>} />)
    const anchor = view.getByRole('button', { name: 'anchor' })
    vi.spyOn(anchor, 'matches').mockReturnValue(true)
    fireEvent.focus(anchor)
    const inner = view.getByRole('button', { name: 'inside card' })
    fireEvent.keyDown(inner, { key: 'a' })
    fireEvent.click(inner)
    expect(view.queryByText('inside card')).not.toBeNull()
    fireEvent.blur(anchor, { relatedTarget: inner })
    expect(view.queryByText('inside card')).not.toBeNull()
    fireEvent.keyDown(inner, { key: 'Escape' })
    expect(view.queryByText('inside card')).toBeNull()
    fireEvent.pointerEnter(anchor)
    act(() => { vi.advanceTimersByTime(0) })
    fireEvent.click(anchor)
    expect(view.queryByText('inside card')).toBeNull()
    vi.spyOn(anchor, 'matches').mockReturnValue(false)
    fireEvent.focus(anchor)
    expect(view.queryByText('inside card')).toBeNull()
  })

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
