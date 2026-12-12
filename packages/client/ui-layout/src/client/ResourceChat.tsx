/** Addressed conversations share the ordinary conversation renderer and provider lifetime. */
import type { ReactNode } from 'react'
import type { SessionProviderComponent, UseResource } from '@hydraharness/harness-client-ui-slots'
import type {} from '@hydraharness/harness-client-runtime/client'
import css from './ResourceChat.module.css'

/**
 * Hold one conversation resource for the tab's lifetime without changing primary selection.
 * @param props - resource address, framework hook/provider, and the parent's authorized conversation renderer.
 * @returns the real addressed conversation or its loading/unavailable state.
 */
export function ResourceChat({ address, useResource, SessionProvider, renderChat }: {
  address: string
  useResource: UseResource
  SessionProvider: SessionProviderComponent
  renderChat: () => ReactNode
}) {
  const resource = useResource<'subagentchat'>(address)
  if (resource.status === 'loading') return <p role="status">Opening conversation…</p>
  if (resource.status !== 'live' || resource.value === undefined) return <p role="alert">Conversation unavailable.</p>
  return <div className={css.root} data-resource-conversation={resource.value.sessionId}>
    <SessionProvider sessionId={resource.value.sessionId}>{renderChat}</SessionProvider>
  </div>
}
