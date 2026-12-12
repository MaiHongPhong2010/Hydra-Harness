/** Catalog-backed enablement controls; the shared frame owns durable card decisions. */
import { useEffect, useRef, useState } from 'react'
import { Button } from '@hydraharness/harness-client-ui-primitives'
import type { PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import type { SessionId } from '@hydraharness/harness-client-runtime/client'
import type { ActionCardId } from './types.ts'
import type {} from './types.ts'
import { ActionCardFallback } from './Fallback.tsx'
import type { OfficialPluginInfo } from './official-plugin-api.ts'
import type { OfficialPluginKey } from './official-plugin-locales.ts'
import css from './OfficialPluginCard.module.css'

declare module '@hydraharness/harness-client-ui-slots' {
  interface LocaleNamespaceMap { 'actionCards.officialPlugin': OfficialPluginKey }
}

/** Registration supplies the read-only catalog callback; mutations use the frame's act callback. */
export interface OfficialPluginInjected {
  describe: (sessionId: SessionId, cardId: ActionCardId) => Promise<OfficialPluginInfo>
}

/** All props come from the keyed slot, its dictionary and its registration callback. */
export type OfficialPluginCardProps = PropsRuntime<'conversation.chat.actionCards.body'>
  & PropsLocale<'actionCards.officialPlugin'> & OfficialPluginInjected

const openPhases = new Set(['failed', 'unconfirmed'])

/**
 * Offer Enable only after the Host confirms an eligible, disabled native plugin.
 * @param props - proposal, durable decision, actions, dictionary and native catalog lookup.
 * @returns catalog facts and user-operated controls, or the shared fallback for invalid details.
 */
export function OfficialPluginCard({ proposal, decision, act, fallbackLabels, describe, sessionId, t }: OfficialPluginCardProps) {
  const name = typeof proposal.details.name === 'string' && proposal.details.name.trim() !== '' ? proposal.details.name : undefined
  const [lookup, setLookup] = useState<{ name: string; value: OfficialPluginInfo | null }>()
  const [loading, setLoading] = useState(true)
  const [attempt, setAttempt] = useState(0)
  const [pending, setPending] = useState(false)
  const [error, setError] = useState<OfficialPluginKey>()
  const inFlight = useRef(false)
  const phase = decision?.phase
  useEffect(() => {
    if (name === undefined) return undefined
    let current = true
    setLoading(true)
    void describe(sessionId, proposal.cardId).then((value) => {
      if (current) { setLookup({ name, value }); setLoading(false) }
    }, () => {
      if (current) { setLookup({ name, value: null }); setLoading(false) }
    })
    return () => { current = false }
  }, [describe, name, sessionId, proposal.cardId, phase, attempt])

  async function run(verb: 'enable' | 'dismiss'): Promise<void> {
    if (inFlight.current) return
    inFlight.current = true
    setPending(true)
    setError(undefined)
    try {
      const result = await act(verb)
      if (result === undefined) setError('transport')
      else if (result.status === 'refused') setError('unavailable')
    } catch {
      setError('transport')
    } finally {
      inFlight.current = false
      setPending(false)
      setAttempt(value => value + 1)
    }
  }

  if (name === undefined) return <ActionCardFallback decision={decision} act={act} labels={fallbackLabels} />
  const current = lookup?.name === name ? lookup.value : undefined
  const available = current?.status === 'available' ? current : undefined
  const settled = phase !== undefined && !openPhases.has(phase)
  const offered = !settled && available?.enabled !== true
  let status: OfficialPluginKey | undefined
  if (phase === 'dismissed') status = 'dismissed'
  else if (phase === 'enabled') status = decision?.data?.application === 'restart-required' ? 'restartRequired' : 'enabled'
  else if (phase === 'already-enabled') status = 'alreadyEnabled'
  else if (!settled && available?.enabled) status = available.restartRequired ? 'restartRequired' : 'alreadyEnabled'
  else if (phase === 'failed') status = 'failed'
  else if (phase === 'unconfirmed') status = 'unconfirmed'
  const lookupProblem = !settled && !loading && (current === null || current?.status === 'refused')
  return <div className={css.body} aria-busy={loading || undefined}>
    <span className={css.kind}>{t('kind')}</span>
    {available !== undefined && <><strong>{available.title}</strong><p className={css.description}>{available.description}</p></>}
    {loading && <p role="status">{t('loading')}</p>}
    {status !== undefined && <p role="status">{t(status)}</p>}
    {lookupProblem && <p role="alert" className={css.error}>{t(current === null ? 'lookupFailed' : 'unavailable')}</p>}
    {offered && error !== undefined && <p role="alert" className={css.error}>{t(error)}</p>}
    {offered && <div className={css.actions}>
      <span className={css.scope}>{t('scope')}</span>
      {lookupProblem && <Button size="sm" variant="ghost" disabled={pending} onClick={() => { setAttempt(value => value + 1) }}>{t('retryLookup')}</Button>}
      <Button size="sm" variant="ghost" disabled={pending} onClick={() => { void run('dismiss') }}>{t(pending ? 'working' : 'dismiss')}</Button>
      {(loading || available !== undefined) && <Button size="sm" variant="primary" disabled={pending || loading} onClick={() => { void run('enable') }}>{t(pending ? 'working' : phase === undefined ? 'enable' : 'retry')}</Button>}
    </div>}
  </div>
}
