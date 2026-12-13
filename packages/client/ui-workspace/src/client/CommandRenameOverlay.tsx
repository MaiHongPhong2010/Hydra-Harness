/** Session-scoped command entry to the shared title editor. */
import { useEffect } from 'react'
import type { SessionId } from '@hydraharness/harness-client-runtime/client'
import type { HostObservable, InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import { SessionRenameDialog } from './SessionRenameDialog.tsx'

/** Captured owner and initial title for one command rename request. */
export interface RenameRequest {
  readonly sessionId: SessionId
  readonly currentTitle: string
}

/** Command-owned state and operations supplied to the Session overlay. */
export interface CommandRenameInjected {
  hooks: { renameRequest: HostObservable<RenameRequest | undefined> }
  closeRename: (sessionId: SessionId) => void
  renameSession: (sessionId: SessionId, title: string) => Promise<void>
}

type Props = Pick<PropsRuntime<'conversation.input.overlay'>, 'sessionId'>
  & PropsLocale<'workspace'> & InjectFace<CommandRenameInjected>

/**
 * Keep command renaming available independently of sidebar visibility.
 * @param props - Overlay Session identity, command request and localized editor actions.
 * @returns An editor for this Session's request, or null when absent.
 */
export function CommandRenameOverlay({ sessionId, useRenameRequest, closeRename, renameSession, t }: Props) {
  const request = useRenameRequest(value => value?.sessionId === sessionId ? value : undefined)
  useEffect(() => () => { closeRename(sessionId) }, [closeRename, sessionId])
  return request === undefined ? null : <SessionRenameDialog key={request.sessionId} target={request}
    renameSession={renameSession} onClose={() => { closeRename(sessionId) }} t={t} />
}
