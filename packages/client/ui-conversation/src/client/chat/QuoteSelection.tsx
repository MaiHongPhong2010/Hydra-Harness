/** Active-transcript quote selection over the existing session composer. */
import { useEffect, useRef, useState } from 'react'
import type { RefObject } from 'react'
import { Button } from '@hydraharness/harness-client-ui-primitives'
import css from './QuoteSelection.module.css'

/** Current visible selection admitted by one transcript. */
export interface TranscriptQuoteSelection {
  text: string
  rect: DOMRect
}

/**
 * Admit a nonblank range wholly inside one visible message text source.
 * @param root - this active transcript's flow container.
 * @param selection - current document selection.
 * @returns its visible text and positioning rectangle, or null for unrelated UI.
 */
export function transcriptQuoteSelection(root: HTMLElement, selection: Selection | null): TranscriptQuoteSelection | null {
  if (selection === null || selection.isCollapsed || selection.rangeCount !== 1) return null
  const range = selection.getRangeAt(0)
  const elementOf = (node: Node): Element | null => node instanceof Element ? node : node.parentElement
  const start = elementOf(range.startContainer)
  const end = elementOf(range.endContainer)
  if (start === null || end === null) return null
  const source = start.closest('[data-message-quote-source]')
  if (source === null || source !== end.closest('[data-message-quote-source]') || !root.contains(source)) return null
  if (source.closest('[hidden], [inert], [data-pending-steering]') !== null
    || start.closest('button, input, textarea, select, [contenteditable]') !== null
    || end.closest('button, input, textarea, select, [contenteditable]') !== null) return null
  const text = selection.toString()
  if (text.trim() === '') return null
  return { text, rect: range.getBoundingClientRect() }
}

interface QuoteSelectionProps {
  root: RefObject<HTMLDivElement | null>
  sessionId: string
  writable: boolean
  insertQuote: ((text: string, at: number) => number | false) | undefined
  label: string
}

/**
 * Keep one selection action attached to this Chat lifetime.
 * @param props - active flow, session writability, and the existing draft action.
 * @returns a keyboard-accessible action near the current pointer or keyboard selection.
 */
export function QuoteSelection({ root, sessionId, writable, insertQuote, label }: QuoteSelectionProps) {
  const [position, setPosition] = useState<{ left: number; top: number } | null>(null)
  const action = useRef<HTMLDivElement>(null)
  const focusFrame = useRef<number | undefined>(undefined)

  const composer = (): HTMLTextAreaElement | undefined => {
    const host = root.current?.closest('[data-conversation-scroll]')
    const textarea = [...(host?.querySelectorAll<HTMLTextAreaElement>('textarea[data-quote-composer]') ?? [])]
      .find(element => element.dataset.quoteComposer === sessionId)
    return textarea !== undefined && !textarea.disabled && !textarea.readOnly
      && textarea.dataset.phase === 'plain' && textarea.getClientRects().length > 0
      && textarea.closest('[hidden], [inert]') === null ? textarea : undefined
  }

  useEffect(() => {
    const flow = root.current
    if (flow === null || !writable || insertQuote === undefined) { setPosition(null); return }
    const doc = flow.ownerDocument
    let dragging = false
    const update = (): void => {
      const selection = dragging || composer() === undefined ? null : transcriptQuoteSelection(flow, doc.getSelection())
      if (selection === null || flow.closest('[hidden], [inert]') !== null) { setPosition(null); return }
      const rect = selection.rect
      if (rect.bottom <= 0 || rect.top >= window.innerHeight || rect.right <= 0 || rect.left >= window.innerWidth) {
        setPosition(null); return
      }
      const width = action.current?.offsetWidth || 140
      const height = action.current?.offsetHeight || 32
      const left = Math.max(8, Math.min(rect.left, window.innerWidth - width - 8))
      const top = rect.top >= height + 16 ? rect.top - height - 8 : Math.min(rect.bottom + 8, window.innerHeight - height - 8)
      setPosition(current => current?.left === left && current.top === top ? current : { left, top })
    }
    const outside = (event: PointerEvent): void => {
      dragging = event.button === 0 && event.target instanceof Node && flow.contains(event.target)
      if (event.target instanceof Node && !flow.contains(event.target) && !action.current?.contains(event.target)) setPosition(null)
    }
    const pointerUp = (event: PointerEvent): void => {
      const selectedHere = dragging || (event.target instanceof Node && flow.contains(event.target))
      dragging = false
      if (selectedHere) update()
    }
    const keyUp = (event: KeyboardEvent): void => { if (event.key !== 'Escape') update() }
    const escape = (event: KeyboardEvent): void => { if (event.key === 'Escape') setPosition(null) }
    const observer = new MutationObserver(update)
    const host = flow.closest('[data-conversation-scroll]')
    if (host !== null) observer.observe(host, { subtree: true, attributes: true,
      attributeFilter: ['disabled', 'readonly', 'hidden', 'inert', 'data-phase'] })
    doc.addEventListener('selectionchange', update)
    doc.addEventListener('pointerup', pointerUp)
    doc.addEventListener('keyup', keyUp)
    doc.addEventListener('pointerdown', outside)
    doc.addEventListener('keydown', escape)
    doc.addEventListener('scroll', update, true)
    window.addEventListener('resize', update)
    return () => {
      observer.disconnect()
      doc.removeEventListener('selectionchange', update)
      doc.removeEventListener('pointerup', pointerUp)
      doc.removeEventListener('keyup', keyUp)
      doc.removeEventListener('pointerdown', outside)
      doc.removeEventListener('keydown', escape)
      doc.removeEventListener('scroll', update, true)
      window.removeEventListener('resize', update)
      if (focusFrame.current !== undefined) cancelAnimationFrame(focusFrame.current)
    }
  }, [root, sessionId, writable, insertQuote])

  return position === null || !writable || insertQuote === undefined ? null : <div
    ref={action} className={css.action} style={position} data-quote-selection-action>
    <Button size="sm" variant="outline" aria-label={label}
      onPointerDown={(event) => { event.preventDefault() }}
      onClick={() => {
        const flow = root.current
        const textarea = composer()
        const selection = flow === null ? null : transcriptQuoteSelection(flow, flow.ownerDocument.getSelection())
        if (textarea === undefined || selection === null) { setPosition(null); return }
        const caret = insertQuote(selection.text, textarea.selectionEnd)
        if (caret === false) return
        flow?.ownerDocument.getSelection()?.removeAllRanges()
        setPosition(null)
        focusFrame.current = requestAnimationFrame(() => {
          focusFrame.current = undefined
          if (!textarea.isConnected || textarea.dataset.quoteComposer !== sessionId || textarea.disabled || textarea.readOnly) return
          textarea.focus({ preventScroll: true })
          textarea.setSelectionRange(caret, caret)
        })
      }}>{label}</Button>
  </div>
}
