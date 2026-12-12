/** Exact-address subagent conversation resources with independently held sessions. */
import type {
  ISessions, SessionId, SessionReference, SubagentAddress,
} from '@hydraharness/harness-client-runtime/client'
import type { ResourceProvider } from '@hydraharness/harness-client-ui-slots'

/**
 * Encode the exact parent, child and continuation mode without selecting a chat.
 * @param address - authoritative catalog child address.
 * @returns the shared conversation resource URL.
 */
export function subagentChatAddress(address: SubagentAddress): string {
  const query = new URLSearchParams({ parent: address.parentSessionId, mode: address.mode })
  return `dsh-resource://subagentchat/session/${encodeURIComponent(address.childSessionId)}?${query}`
}

/**
 * Decode a resource URL without accepting an ambiguous parent or continuation mode.
 * @param value - resource URL from the client resource registry.
 * @returns its listed identity or direct-parent address; undefined for invalid addresses.
 */
export function parseSubagentChatAddress(value: string): SessionId | SubagentAddress | undefined {
  let url: URL
  try { url = new URL(value) } catch { return undefined }
  if (url.protocol !== 'dsh-resource:' || url.hostname !== 'subagentchat'
    || url.username !== '' || url.password !== '' || url.port !== '' || url.hash !== '') return undefined
  const match = /^\/session\/([^/]+)$/.exec(url.pathname)
  if (match?.[1] === undefined) return undefined
  let child: string
  try { child = decodeURIComponent(match[1]) } catch { return undefined }
  if (child.trim() === '' || /[\u0000-\u001f\u007f]/.test(child)) return undefined
  if (url.search === '') return child as SessionId
  const keys = [...url.searchParams.keys()]
  if (keys.length !== 2 || keys.filter(key => key === 'parent').length !== 1
    || keys.filter(key => key === 'mode').length !== 1) return undefined
  const parent = url.searchParams.get('parent')
  const mode = url.searchParams.get('mode')
  if (parent === null || parent.trim() === '' || /[\u0000-\u001f\u007f]/.test(parent)
    || parent === child || (mode !== 'one-shot' && mode !== 'continuable')) return undefined
  return { parentSessionId: parent as SessionId, childSessionId: child as SessionId, mode }
}

/**
 * Serve addressed sessions without changing the main conversation's selection.
 * @param sessions - shared session lifetime and authoritative catalog owner.
 * @returns the sole subagentchat provider for the client resource registry.
 */
export function subagentChatResourceProvider(sessions: ISessions): ResourceProvider<'subagentchat'> {
  return {
    protocol: 'subagentchat',
    async *open(resourceAddress, { signal }) {
      const cancelled = (): boolean => signal.aborted
      const address = parseSubagentChatAddress(resourceAddress)
      if (address === undefined) {
        yield { ok: false, error: { code: 'gateway/bad-request', message: 'Invalid conversation address.', details: {} } }
        return
      }
      if (cancelled()) return
      if (typeof address !== 'string') await sessions.refreshSubagents(address.parentSessionId)
      if (cancelled()) return
      let reference: SessionReference
      try { reference = sessions.retain(address, { signal }) } catch {
        if (!cancelled()) {
          yield { ok: false, error: { code: 'gateway/not-found', message: 'Conversation is unavailable.', details: {} } }
        }
        return
      }
      let changed = true
      let wake: (() => void) | undefined
      const notify = (): void => {
        changed = true
        wake?.()
      }
      const unsubscribe = reference.session.subscribe(notify)
      signal.addEventListener('abort', notify, { once: true })
      let previous: 'live' | 'failed' | undefined
      try {
        while (!cancelled()) {
          if (!changed) await new Promise<void>((resolve) => { wake = resolve })
          wake = undefined
          changed = false
          if (cancelled()) break
          const snapshot = reference.session.getSnapshot()
          const status = snapshot.openState === 'error' || snapshot.removed ? 'failed' : 'live'
          if (status === previous) continue
          previous = status
          if (status === 'failed') {
            yield { ok: false, error: { code: 'gateway/not-found', message: 'Conversation is unavailable.', details: {} } }
          } else yield { ok: true, value: reference }
        }
      } finally {
        signal.removeEventListener('abort', notify)
        unsubscribe()
        reference.release()
      }
    },
  }
}
