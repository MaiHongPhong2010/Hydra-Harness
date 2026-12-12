/** Root-only mode controls; saved mode and tasks remain in the Session projection. */
import { useEffect, useId, useRef, useState } from 'react'
import { Button, IconChevronRightOutline14, Modal, Switch } from '@hydraharness/harness-client-ui-primitives'
import type { HostObservable, InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import type { SessionId } from '@hydraharness/harness-client-runtime/client'
import type {} from '@hydraharness/harness-client-ui-model-selection/client'
import type {} from './types.ts'
import type { TeamCapability } from './api.ts'
import css from './TeamMode.module.css'

/** Per-root metadata and operations supplied by the plugin's owning registration. */
export interface TeamModeInjected {
  hooks: { capability: HostObservable<TeamCapability> }
  probe: () => Promise<boolean | null>
  select: (enabled: boolean) => Promise<void>
  requestDisable: () => void
}

type SummaryProps = PropsRuntime<'conversation.input.model.options'> & PropsLocale<'agent-team'> & InjectFace<TeamModeInjected>
type PaneProps = PropsRuntime<'conversation.input.model.pane'> & PropsLocale<'agent-team'> & InjectFace<TeamModeInjected>

/**
 * Render the saved root mode without changing it.
 * @param props - root projection hooks and menu navigation.
 * @returns the supported root's Team row, otherwise nothing.
 */
export function TeamModeSummary(props: SummaryProps) {
  const addressed = props.useSession(state => state.subagent !== null)
  const listed = props.useSessions(state => state.byId[props.sessionId]?.origin === 'subagent')
  const capability = props.useCapability(state => state)
  const mode = props.useProjection('agentTeam')
  if (addressed || listed || capability.available !== true) return null
  return <button type="button" role="menuitem" data-hydra-control="action" className={css.summary}
    aria-label={`${props.t('title')} ${props.t(mode?.enabled ? 'on' : 'off')}`}
    disabled={props.locked} onClick={() => { props.openPane({ key: 'agent-team', title: props.t('title') }) }}>
    <span>{props.t('title')}</span><span className={css.selection}>{props.t(mode?.enabled ? 'on' : 'off')}</span><IconChevronRightOutline14 />
  </button>
}

/**
 * Render the root settings pane with fresh request-history metadata.
 * @param props - root projection hooks and acknowledged mode operations.
 * @returns root Team controls, otherwise nothing.
 */
export function TeamModePane(props: PaneProps) {
  const addressed = props.useSession(state => state.subagent !== null)
  const listed = props.useSessions(state => state.byId[props.sessionId]?.origin === 'subagent')
  if (addressed || listed) return null
  return <RootPane key={props.sessionId} {...props} />
}

function RootPane({
  useCapability, useProjection, locked, probe, select: selectMode, requestDisable, dismiss, reportFailure, t,
}: PaneProps) {
  const capability = useCapability(state => state)
  const mode = useProjection('agentTeam')
  const [phase, setPhase] = useState<'loading' | 'idle' | 'saving'>('loading')
  const pending = phase !== 'idle'
  const description = useId()
  const pane = useRef<HTMLDivElement>(null)
  const focused = useRef(false)
  useEffect(() => {
    let active = true
    void probe().finally(() => { if (active) setPhase('idle') })
    return () => { active = false }
  }, [probe])
  useEffect(() => {
    if (focused.current || locked || pending || capability.hasUsedModel === null) return
    const toggle = pane.current?.querySelector<HTMLButtonElement>('[role="switch"]')
    if (toggle && !toggle.disabled) { toggle.focus(); focused.current = true }
  }, [capability.hasUsedModel, locked, pending])
  if (capability.available !== true) return null
  const select = async (): Promise<void> => {
    if (pending || locked || capability.hasUsedModel === null) return
    setPhase('saving')
    try {
      const enabled = mode?.enabled !== true
      if (!enabled) {
        const used = await probe()
        if (used === null) throw new Error('Team settings are unavailable.')
        if (used) {
          dismiss()
          queueMicrotask(requestDisable)
          return
        }
      }
      await selectMode(enabled)
    } catch (error: unknown) {
      reportFailure(t('saveFailed', { message: error instanceof Error ? error.message : String(error) }))
    } finally { setPhase('idle') }
  }
  return <div ref={pane} className={css.pane}>
    <div className={css.switchRow}>
      <span>{t('enable')}</span><Switch checked={mode?.enabled === true} aria-label={t('enable')}
        aria-describedby={description} disabled={locked || phase === 'loading'}
        aria-disabled={pending || capability.hasUsedModel === null} onClick={() => { void select() }} />
    </div>
    <p id={description} className={css.description}>{t('description')}</p>
  </div>
}

/** Session-targeted confirmation owned outside the model menu lifetime. */
export interface DisableInjected {
  hooks: { disableRequest: HostObservable<SessionId | null> }
  cancel: (session: SessionId) => void
  disable: (session: SessionId) => Promise<void>
}

/**
 * Keep the originating root and a write failure visible until cancellation or acknowledgment.
 * @param props - root overlay observation and targeted mode callbacks.
 * @returns the active disable dialog, otherwise nothing.
 */
export function TeamDisableConfirmation({ useDisableRequest, cancel, disable, t }: PropsRuntime<'shell.overlay'> & PropsLocale<'agent-team'> & InjectFace<DisableInjected>) {
  const session = useDisableRequest(value => value)
  return session === null ? null : <DisableForm key={session} session={session} cancel={cancel} disable={disable} t={t} />
}

function DisableForm({ session, cancel, disable, t }: Pick<DisableInjected, 'cancel' | 'disable'> & { session: SessionId } & PropsLocale<'agent-team'>) {
  const [pending, setPending] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const close = (): void => { if (!pending) cancel(session) }
  const save = async (): Promise<void> => {
    if (pending) return
    setPending(true)
    try { await disable(session); cancel(session) }
    catch (failure: unknown) { setError(t('saveFailed', { message: failure instanceof Error ? failure.message : String(failure) })) }
    finally { setPending(false) }
  }
  return <Modal open title={t('disableTitle')} closeLabel={t('close')} onClose={close} footer={<>
    <Button variant="outline" disabled={pending} onClick={close}>{t('cancel')}</Button>
    <Button variant="primary" disabled={pending} onClick={() => { void save() }}>{t('disable')}</Button>
  </>}>
    <p>{t('disableDescription')}</p><p>{t('disableWarning')}</p>
    {error !== null && <p role="alert" className={css.error}>{error}</p>}
  </Modal>
}
