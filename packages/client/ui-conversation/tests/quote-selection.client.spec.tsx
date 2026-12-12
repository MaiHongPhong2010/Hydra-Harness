// @vitest-environment jsdom
import { createRef } from 'react'
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { QuoteSelection, transcriptQuoteSelection } from '../src/client/chat/QuoteSelection.tsx'
import { insertQuoteDraft } from '../src/client/input/quotes.ts'

const oldRect = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect')
beforeEach(() => {
  vi.useFakeTimers()
  Object.defineProperty(Range.prototype, 'getBoundingClientRect', { configurable: true, value: () => new DOMRect(120, 100, 80, 20) })
  const rect = new DOMRect(0, 600, 400, 60)
  vi.spyOn(HTMLElement.prototype, 'getClientRects').mockReturnValue(Object.assign([rect], { item: (index: number) => index === 0 ? rect : null }))
  vi.stubGlobal('requestAnimationFrame', (run: FrameRequestCallback) => setTimeout(() => { run(0) }, 16))
  vi.stubGlobal('cancelAnimationFrame', clearTimeout)
})
afterEach(() => {
  document.getSelection()?.removeAllRanges()
  cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks()
  if (oldRect === undefined) Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect')
  else Object.defineProperty(Range.prototype, 'getBoundingClientRect', oldRect)
})

function bench(writable = true) {
  const root = createRef<HTMLDivElement>()
  const insertQuote = vi.fn((text: string, at?: number): number | false => {
    const input = screen.getByTestId<HTMLTextAreaElement>('composer')
    const next = insertQuoteDraft(input.value, text, at ?? input.value.length)
    if (next === undefined) return false
    input.value = next.draft
    return next.caret
  })
  const view = render(<div data-conversation-scroll>
    <div ref={root} data-chat-flow>
      <p data-message-quote-source data-testid="source">alpha <strong>beta</strong></p>
      <p data-message-quote-source data-testid="other">other text</p>
      <button type="button">Transcript action</button>
    </div>
    <textarea data-testid="composer" data-quote-composer="session" data-phase="plain" defaultValue="draft" />
    <QuoteSelection root={root} sessionId="session" writable={writable} insertQuote={insertQuote} label="Quote selection" />
  </div>)
  const input = screen.getByTestId<HTMLTextAreaElement>('composer')
  input.setSelectionRange(2, 4)
  return { root, input, insertQuote, view }
}
function select(start: Node, end = start, endOffset = end.textContent?.length ?? 0) {
  const range = document.createRange()
  range.setStart(start, 0); range.setEnd(end, endOffset)
  const selection = document.getSelection()
  selection?.removeAllRanges(); selection?.addRange(range)
  fireEvent(document, new Event('selectionchange'))
  return selection
}

describe('active transcript quote selection', () => {
  it('admits one message range and preserves existing draft text at the saved selection end', async () => {
    const b = bench()
    const source = screen.getByTestId('source')
    select(source.firstChild as Text, source.querySelector('strong')?.firstChild as Text, 4)
    const button = screen.getByRole('button', { name: 'Quote selection' })
    fireEvent.pointerDown(button)
    fireEvent.click(button)
    expect(b.insertQuote).toHaveBeenCalledExactlyOnceWith('alpha beta', 4)
    expect(b.input.value).toBe('draf\n\n> alpha beta\n\nt')
    await act(async () => { await vi.advanceTimersByTimeAsync(17) })
    expect(document.activeElement).toBe(b.input)
    expect(b.input.selectionStart).toBe(20)
    expect(document.getSelection()?.isCollapsed).toBe(true)
  })

  it('rejects ranges crossing message sources or outside the active transcript', () => {
    const b = bench()
    const first = screen.getByTestId('source').firstChild as Text
    const second = screen.getByTestId('other').firstChild as Text
    const selection = select(first, second)
    expect(transcriptQuoteSelection(b.root.current as HTMLElement, selection)).toBeNull()
    expect(screen.queryByRole('button', { name: 'Quote selection' })).toBeNull()
  })

  it('does not offer insertion when the shown composer is disabled or the session is read-only', () => {
    const b = bench(false)
    select(screen.getByTestId('source').firstChild as Text)
    expect(screen.queryByRole('button', { name: 'Quote selection' })).toBeNull()
    b.view.unmount()
    const next = bench()
    next.input.disabled = true
    select(screen.getByTestId('source').firstChild as Text)
    expect(screen.queryByRole('button', { name: 'Quote selection' })).toBeNull()
  })

  it('supports keyboard selection placement and Escape without reopening on keyup', () => {
    bench()
    select(screen.getByTestId('source').firstChild as Text)
    fireEvent.keyUp(document, { key: 'ArrowRight', shiftKey: true })
    const button = screen.getByRole('button', { name: 'Quote selection' })
    expect(button.parentElement?.style.top).toBe('60px')
    fireEvent.keyDown(button, { key: 'Escape' })
    fireEvent.keyUp(document, { key: 'Escape' })
    expect(screen.queryByRole('button', { name: 'Quote selection' })).toBeNull()
  })
})
