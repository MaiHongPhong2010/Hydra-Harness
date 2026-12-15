/** Keyboard focus ownership shared by dialogs and navigation drawers. */
import { useLayoutEffect, useMemo, useRef } from 'react'
import type { RefObject } from 'react'
import { tabbable } from 'tabbable'

/**
 * Confine focus to the topmost dialog and restore its opener on dismissal.
 * @param open - Whether the element currently acts as a modal dialog.
 * @param dialogRef - Persistent dialog element.
 * @param onClose - Escape dismissal callback.
 * @returns No value.
 */
export function useDialogFocus(open: boolean, dialogRef: RefObject<HTMLElement | null>, onClose: () => void): void {
  const closeRef = useRef(onClose)
  useLayoutEffect(() => { closeRef.current = onClose }, [onClose])
  // Capture the opener before a descendant's autoFocus runs during commit.
  const opener = useMemo(() => open ? document.activeElement : null, [open])
  const previousOpener = useRef<Element | null>(null)
  useLayoutEffect(() => {
    if (open) previousOpener.current = opener
    else {
      const target = previousOpener.current
      previousOpener.current = null
      if (target instanceof HTMLElement && target.isConnected) target.focus()
    }
  }, [open, opener])
  useLayoutEffect(() => {
    const dialog = dialogRef.current
    if (!open || dialog === null) return
    const doc = dialog.ownerDocument
    const isTopmost = () => Array.from(doc.querySelectorAll('[role="dialog"][aria-modal="true"]')).at(-1) === dialog
    const focusFirst = () => { (tabbable(dialog)[0] ?? dialog).focus() }
    if (isTopmost() && !dialog.contains(doc.activeElement)) focusFirst()
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || !isTopmost()) return
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopImmediatePropagation()
        closeRef.current()
      } else if (e.key === 'Tab') {
        const candidates = tabbable(dialog)
        const first = candidates[0] ?? dialog
        const last = candidates.at(-1) ?? dialog
        const atEdge = doc.activeElement === (e.shiftKey ? first : last)
        if (atEdge || !candidates.includes(doc.activeElement as HTMLElement)) {
          e.preventDefault()
          const target = e.shiftKey ? last : first
          target.focus()
        }
      }
    }
    const onFocus = (e: FocusEvent) => {
      if (isTopmost() && e.target instanceof Node && !dialog.contains(e.target)) focusFirst()
    }
    doc.addEventListener('keydown', onKeyDown)
    doc.addEventListener('focusin', onFocus)
    return () => {
      doc.removeEventListener('keydown', onKeyDown)
      doc.removeEventListener('focusin', onFocus)
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus()
    }
  }, [open, opener])
}
