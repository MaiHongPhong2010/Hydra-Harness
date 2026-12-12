/** Keyed registration of the native plugin recommendation body. */
import type { Context } from '@hydraharness/cordis'
import type { ConnectionHandle } from '@hydraharness/harness-client-connection/client'
import type {} from '@hydraharness/harness-client-locale/client'
import { OfficialPluginCard } from './OfficialPluginCard.tsx'
import { createOfficialPluginLookup } from './official-plugin-api.ts'
import { en } from './official-plugin-locales.ts'

/**
 * Mount the catalog-backed native enablement body over the shared card frame.
 * @param ctx - owning conversation plugin context with slots, locale and connection.
 */
export function registerOfficialPluginCard(ctx: Context): void {
  const describe = createOfficialPluginLookup((ctx.get('connection') as ConnectionHandle).rpc)
  ctx.effect(() => ctx.locale.register('actionCards.officialPlugin', { en }), 'ui-conversation: native plugin card dictionary')
  ctx.slots.inject('conversation.chat.actionCards.body', () => ctx.slots.register({
    name: 'conversation.chat.actionCards.body', key: 'enable_official_plugin', locale: 'actionCards.officialPlugin',
    inject: () => ({ describe }),
  }, OfficialPluginCard))
}
