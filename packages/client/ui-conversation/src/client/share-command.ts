/** Explicit, browser-local sharing of visible text after complete history preparation. */
import type { ClientContext, ConversationSnapshot, SessionFace, SessionId, UserMessageNode } from '@hydraharness/harness-client-runtime/client'
import type { CommandRegistry } from '@hydraharness/harness-client-ui-input-trigger/client'
import type { AssistantChatData } from './contract/chat-nodes.ts'
import { NS } from './locales.ts'

/**
 * Register the session-addressed /share picker; each export requires the popup's privacy confirmation.
 * @param ctx - owning client scope with commandUi, sessions, and locale available.
 */
export function registerShareCommand(ctx: ClientContext): void {
  const commands = ctx.get('commandUi') as CommandRegistry
  const t = ctx.locale.bind(NS)
  const snapshot = (id: SessionId): ConversationSnapshot | undefined => ctx.sessions.binding(id)?.session.getSnapshot()
  const prepared = new Map<SessionId, { source: SessionFace; text: string | undefined; cleanup(): void }>()
  ctx.effect(() => () => { for (const entry of prepared.values()) entry.cleanup() }, 'ui-conversation: share preparations')
  const transcript = (state: ConversationSnapshot): string => {
    const messages: string[] = []
    for (const key of state.chat.order) {
      const node = state.chat.nodes.get(key)
      if (node === undefined || node.visibility !== 'visible') continue
      let body = ''
      let role = t('share.user')
      if (node.kind === 'user' || node.kind === 'steering') {
        body = (node.data as UserMessageNode).content
          .flatMap(block => block.type === 'text' ? [block.text] : []).join('\n\n')
      } else if (node.kind === 'assistant-step') {
        const assistant = node.data as AssistantChatData
        if (assistant.status === 'running') continue
        role = t('share.assistant')
        body = assistant.blocks.flatMap(block => block.kind === 'text' ? [block.text] : []).join('\n\n')
      }
      if (body.trim() !== '') messages.push(`## ${role}\n\n${body}`)
    }
    if (messages.length === 0) throw new Error(t('share.empty'))
    return `# ${t('share.title')}\n\n> ${t('share.scope')}\n\n${messages.join('\n\n---\n\n')}\n`
  }
  ctx.effect(() => commands.register({
    name: 'share',
    description: t('share.description'),
    available: session => snapshot(session.sessionId) !== undefined,
    ui: {
      kind: 'popupSelect',
      options: async (session, signal) => {
        prepared.get(session.sessionId)?.cleanup()
        signal.throwIfAborted()
        const source = ctx.sessions.binding(session.sessionId)?.session
        if (source === undefined) throw new Error(t('share.unavailable'))
        const cleanup = (): void => {
          signal.removeEventListener('abort', cleanup)
          if (prepared.get(session.sessionId) === entry) prepared.delete(session.sessionId)
        }
        const entry = { source, cleanup, text: undefined as string | undefined }
        prepared.set(session.sessionId, entry)
        signal.addEventListener('abort', cleanup, { once: true })
        try {
          if (source.loadAllHistory !== undefined) {
            try {
              await source.loadAllHistory(signal)
            } catch {
              throw new Error(t(signal.aborted ? 'share.cancelled' : 'share.historyFailed'))
            }
          } else if (source.getSnapshot().hasMore) {
            throw new Error(t('share.historyUnavailable'))
          }
          if (signal.aborted || prepared.get(session.sessionId) !== entry) throw new Error(t('share.cancelled'))
          if (ctx.sessions.binding(session.sessionId)?.session !== source) throw new Error(t('share.unavailable'))
          entry.text = transcript(source.getSnapshot())
        } catch (error) {
          cleanup()
          throw error
        }
        const browser = navigator as Partial<Pick<Navigator, 'clipboard' | 'share'>>
        const confirmation = {
          title: t('share.title'), description: t('share.privacy'),
          acknowledgeLabel: t('share.acknowledge'), cancelLabel: t('share.cancel'), confirmLabel: t('share.confirm'),
        }
        return [
          ...(typeof browser.clipboard?.writeText === 'function'
            ? [{ id: 'copy', label: t('share.copy'), detail: t('share.scope'), confirmation }] : []),
          { id: 'download', label: t('share.download'), detail: t('share.scope'), confirmation },
          ...(globalThis.isSecureContext && typeof browser.share === 'function'
            ? [{ id: 'system', label: t('share.system'), detail: t('share.scope'), confirmation }] : []),
        ]
      },
      onSelect: async (option, session) => {
        const entry = prepared.get(session.sessionId)
        if (entry?.text === undefined || ctx.sessions.binding(session.sessionId)?.session !== entry.source) {
          throw new Error(t('share.unavailable'))
        }
        const state = entry.source.getSnapshot()
        if (state.removed || state.openState !== 'open') throw new Error(t('share.unavailable'))
        const text = entry.text
        const browser = navigator as Partial<Pick<Navigator, 'clipboard' | 'share'>>
        if (option.id === 'copy' && typeof browser.clipboard?.writeText === 'function') {
          await browser.clipboard.writeText(text)
        } else if (option.id === 'download') {
          const url = URL.createObjectURL(new Blob([text], { type: 'text/markdown;charset=utf-8' }))
          const link = document.createElement('a')
          link.href = url
          link.download = 'chat.md'
          try {
            link.click()
          } finally {
            setTimeout(() => { URL.revokeObjectURL(url) }, 0)
          }
        } else if (option.id === 'system' && globalThis.isSecureContext && typeof browser.share === 'function') {
          await browser.share({ title: t('share.title'), text })
        } else {
          throw new Error(t('share.unavailable'))
        }
        entry.cleanup()
      },
    },
  }), 'ui-conversation: share command')
}
