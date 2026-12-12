/** Dismiss-only controls for unavailable or unreadable action kinds. */
import { useRef, useState } from 'react'
import { Button } from '@hydraharness/harness-client-ui-primitives'
import type { ActionCardBodyOwnerProps, ActionCardFallbackLabels } from './types.ts'
import css from './Card.module.css'

/**
 * Render durable dismissal state or one explicitly requested Not now action.
 * @param props - latest decision, card-bound action, and localized labels.
 * @returns controls without duplicating the frame's title or brief.
 */
export function ActionCardFallback({ decision, act, labels }:
  Pick<ActionCardBodyOwnerProps, 'decision' | 'act'> & { labels: ActionCardFallbackLabels }) {
  const pending = useRef(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<'transport' | 'unavailable'>()
  const dismiss = async (): Promise<void> => {
    if (pending.current || decision !== undefined) return
    pending.current = true
    setBusy(true)
    setError(undefined)
    try {
      const result = await act('dismiss')
      if (result === undefined) setError('transport')
      else if (result.status === 'refused') setError('unavailable')
    } catch {
      // A lost reply cannot establish failure; the durable projection supplies the decision.
      setError('transport')
    } finally {
      pending.current = false
      setBusy(false)
    }
  }
  return <>
    {decision?.phase === 'dismissed' && <p role="status" className={css.status}>{labels.dismissed}</p>}
    {error !== undefined && <p role="alert" className={css.status}>{labels[error]}</p>}
    {decision === undefined && <footer className={css.footer}>
      <Button variant="ghost" size="sm" disabled={busy} onClick={() => { void dismiss() }}>{labels.dismiss}</Button>
    </footer>}
  </>
}
