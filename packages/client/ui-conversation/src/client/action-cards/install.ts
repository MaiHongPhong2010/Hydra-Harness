/** The existing conversation plugin's Action Card frame and kind contributions. */
import type { Context } from '@hydraharness/cordis'
import type { ConnectionHandle } from '@hydraharness/harness-client-connection/client'
import { ActionCardTail } from './Card.tsx'
import { en } from './locales.ts'
import { actionResult } from './rpc.ts'
import type { ActionCardTailInjected } from './types.ts'
import { registerOfficialPluginCard } from './official-plugin.ts'
import { registerCreatorCard } from './creator.ts'

/**
 * Register one frame contribution beside the other completed-turn extensions.
 * @param ctx - existing conversation plugin context owning every effect.
 */
export function registerActionCards(ctx: Context): void {
  ctx.effect(() => ctx.locale.register('actionCards', { en }), 'conversation: Action Card copy')
  ctx.slots.inject('conversation.chat.actionCards', () => ctx.slots.register({
    name: 'conversation.chat.actionCards', locale: 'actionCards',
    children: { 'conversation.chat.actionCards.body': { kind: 'keyed', scope: 'session' } },
    inject: (sessionId): ActionCardTailInjected => ({
      act: async (cardId, action, verb, payload) => {
        const connection = ctx.get('connection') as ConnectionHandle
        const result = await connection.rpc.call('/api', 'actionCards/act', {
          args: { sessionId, cardId, verb, ...(payload === undefined ? {} : { payload }) },
        })
        return result.ok ? actionResult(result.value, cardId, action) : undefined
      },
    }),
  }, ActionCardTail))
  registerOfficialPluginCard(ctx)
  registerCreatorCard(ctx)
}
