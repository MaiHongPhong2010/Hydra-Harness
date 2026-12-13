/* Ask the session's agent to prepare repository instructions with its usual tools and permissions. */
import type { ClientContext } from '@hydraharness/harness-client-runtime/client'
import type { CommandRegistry } from '@hydraharness/harness-client-ui-input-trigger/client'
import { NS } from './locales.ts'

/**
 * Register /init on the submitting conversation, including when another chat takes focus.
 * @param ctx - command registration scope.
 */
export function registerInitCommand(ctx: ClientContext): void {
  const registry = ctx.get('commandUi') as CommandRegistry
  const sessions = ctx.sessions
  const t = ctx.locale.bind(NS)
  ctx.effect(() => registry.register({
    name: 'init',
    description: t('init.description'),
    available: session => sessions.subagentAddress(session.sessionId) === undefined,
    ui: {
      kind: 'action',
      async run({ sessionId }) {
        const conversation = sessions.scope(sessionId)?.get('conversation')
        if (conversation === undefined) throw new Error(t('init.sessionMissing'))
        const cwd = sessions.list.getSnapshot().byId[sessionId]?.cwd
        if (!cwd && !ctx.workspaces.list.getSnapshot().items.some(item => item.sessionIds.includes(sessionId))) {
          throw new Error(t('init.workspaceMissing'))
        }
        await conversation.send(t('init.request'))
      },
    },
  }), 'ui-conversation: /init')
}
