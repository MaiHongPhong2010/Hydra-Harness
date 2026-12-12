/** Explicit creation and lifecycle controls for a personalized-page proposal. */
import { useId, useRef, useState } from 'react'
import { Button } from '@hydraharness/harness-client-ui-primitives'
import type { PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import type { ActionCardDecision, ActionCardFields } from './types.ts'
import type { CreatorKey } from './creator-locales.ts'
import { ActionCardFallback } from './Fallback.tsx'
import css from './OfficialPluginCard.module.css'

declare module '@hydraharness/harness-client-ui-slots' {
  interface LocaleNamespaceMap { 'actionCards.creator': CreatorKey }
}

/** Personalized-page controls receive the shared proposal, decision and scoped action. */
export type CreatorCardProps = PropsRuntime<'conversation.chat.actionCards.body'> & PropsLocale<'actionCards.creator'>

type Placement = 'sidebar-left' | 'sidebar-right' | 'page'
type Verb = 'create' | 'cancel' | 'undo' | 'restore' | 'dismiss'
const retryPhases = new Set(['failed', 'cancelled', 'interrupted', 'unconfirmed'])
const statusKeys: Readonly<Record<string, CreatorKey>> = {
  creating: 'creating', installing: 'installing', installed: 'installed', removed: 'removed',
  dismissed: 'dismissed', failed: 'failed', cancelled: 'cancelled', interrupted: 'interrupted', unconfirmed: 'unconfirmed',
}

function placement(value: unknown): Placement | undefined {
  return value === 'sidebar-left' || value === 'sidebar-right' || value === 'page' ? value : undefined
}

/**
 * Offer personalized-page controls for a supported proposed placement.
 * @param props - card proposal, durable state, explicit actions and localized labels.
 * @returns kind controls or the shared dismiss-only fallback for invalid details.
 */
export function CreatorCard(props: CreatorCardProps) {
  const slot = placement(props.proposal.details.slot)
  if (slot === undefined && props.proposal.details.slot !== undefined) {
    return <ActionCardFallback decision={props.decision} act={props.act} labels={props.fallbackLabels} />
  }
  return <CreatorControls key={props.proposal.cardId} {...props} initialSlot={slot ?? 'page'} />
}

function CreatorControls({ decision, act, t, initialSlot }: CreatorCardProps & { initialSlot: Placement }) {
  const [slot, setSlot] = useState<Placement>(placement(decision?.data?.slot) ?? initialSlot)
  const [customLocation, setCustomLocation] = useState(typeof decision?.data?.customLocation === 'string' ? decision.data.customLocation : '')
  const [receipt, setReceipt] = useState<{ baseline: ActionCardDecision | undefined; decision: ActionCardDecision }>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<{ baseline: ActionCardDecision | undefined; key: 'transport' | 'unavailable' | 'unsupportedLocation' }>()
  const locationHintId = useId()
  const pending = useRef(false)
  const current = receipt !== undefined && receipt.baseline === decision ? receipt.decision : decision
  const phase = current?.phase
  const offered = phase === undefined || retryPhases.has(phase)
  const status = phase === undefined ? undefined : statusKeys[phase]
  const unsupported = phase !== undefined && status === undefined
  const supportedLocation = slot !== 'sidebar-right'

  async function run(verb: Verb): Promise<void> {
    if (pending.current || (verb === 'create' && !supportedLocation)) return
    pending.current = true
    setBusy(true)
    setError(undefined)
    const payload: ActionCardFields | undefined = verb === 'create'
      ? { slot, ...(customLocation.trim() === '' ? {} : { customLocation: customLocation.trim() }) }
      : undefined
    try {
      const result = await (payload === undefined ? act(verb) : act(verb, payload))
      if (result === undefined) setError({ baseline: decision, key: 'transport' })
      else if (result.status === 'refused') setError({ baseline: decision, key: result.reason === 'unsupported-location' ? 'unsupportedLocation' : 'unavailable' })
      else setReceipt({ baseline: decision, decision: result.decision })
    } catch {
      // A lost reply leaves the durable projection authoritative.
      setError({ baseline: decision, key: 'transport' })
    } finally {
      pending.current = false
      setBusy(false)
    }
  }

  return <div className={css.body} aria-busy={busy || phase === 'creating' || phase === 'installing' || undefined}>
    {offered && <>
      <label className={css.body}>
        <span>{t('location')}</span>
        <select data-hydra-control="field" value={slot} disabled={busy}
          aria-invalid={!supportedLocation || undefined} aria-describedby={supportedLocation ? undefined : locationHintId}
          onChange={(event) => { const selected = placement(event.target.value); if (selected !== undefined) setSlot(selected) }}>
          <option value="sidebar-left">{t('leftSidebar')}</option>
          <option value="sidebar-right" disabled>{t('rightSidebar')}</option>
          <option value="page">{t('page')}</option>
        </select>
      </label>
      {!supportedLocation && <p id={locationHintId} className={css.scope}>{t('unsupportedLocation')}</p>}
      <label className={css.body}>
        <span>{t('placementNotes')}</span>
        <textarea data-hydra-control="field" rows={2} value={customLocation} disabled={busy}
          onChange={(event) => { setCustomLocation(event.target.value) }} />
      </label>
    </>}
    {status !== undefined && <p role="status">{t(phase === 'installed' && current?.data?.application === 'unconfirmed' ? 'checkPlacement' : status)}</p>}
    {unsupported && <p role="alert" className={css.error}>{t('unavailable')}</p>}
    {error !== undefined && error.baseline === decision && <p role="alert" className={css.error}>{t(error.key)}</p>}
    <div className={css.actions}>
      {offered && <>
        <Button size="sm" variant="ghost" disabled={busy} onClick={() => { void run('dismiss') }}>{t('dismiss')}</Button>
        <Button size="sm" variant="primary" disabled={busy || !supportedLocation} onClick={() => { void run('create') }}>{t(busy ? 'working' : phase === undefined ? 'create' : 'retry')}</Button>
      </>}
      {phase === 'creating' && <Button size="sm" variant="ghost" disabled={busy} onClick={() => { void run('cancel') }}>{t(busy ? 'working' : 'cancel')}</Button>}
      {phase === 'installed' && <Button size="sm" variant="outline" disabled={busy} onClick={() => { void run('undo') }}>{t(busy ? 'working' : 'undo')}</Button>}
      {phase === 'removed' && <Button size="sm" variant="primary" disabled={busy} onClick={() => { void run('restore') }}>{t(busy ? 'working' : 'restore')}</Button>}
    </div>
  </div>
}
