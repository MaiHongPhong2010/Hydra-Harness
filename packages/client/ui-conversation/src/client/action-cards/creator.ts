/** Keyed registration for user-confirmed personalized pages. */
import type { Context } from '@hydraharness/cordis'
import type {} from '@hydraharness/harness-client-locale/client'
import { CreatorCard } from './CreatorCard.tsx'
import { en } from './creator-locales.ts'

/**
 * Register the personalized-page body under the existing Action Card owner.
 * @param ctx - conversation plugin context owning the slot and dictionary lifetimes.
 */
export function registerCreatorCard(ctx: Context): void {
  ctx.effect(() => ctx.locale.register('actionCards.creator', { en }), 'ui-conversation: personalized page card dictionary')
  ctx.slots.inject('conversation.chat.actionCards.body', () => ctx.slots.register({
    name: 'conversation.chat.actionCards.body', key: 'create_personalized_page', locale: 'actionCards.creator',
  }, CreatorCard))
}
