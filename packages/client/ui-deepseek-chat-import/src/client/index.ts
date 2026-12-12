/** Settings contribution for the native Host's DeepSeek archive importer. */
import type { ClientContext } from '@hydraharness/harness-client-runtime/client'
import type { ConnectionHandle } from '@hydraharness/harness-client-connection/client'
import type {} from '@hydraharness/harness-client-locale/client'
import type {} from '@hydraharness/harness-client-ui-settings/client'
import type { ImportInjected } from './ImportRow.tsx'
import { ImportRow } from './ImportRow.tsx'
import { importAccount, readLimits, uploadArchive } from './api.ts'
import { en, type ImportKey } from './locales.ts'

declare module '@hydraharness/harness-client-ui-slots' {
  interface LocaleNamespaceMap {
    /** DeepSeek chat import settings copy. */
    deepseekImport: ImportKey
  }
}

/** Services used by the native archive import action. */
export const inject = ['slots', 'sessions', 'workspaces', 'locale', 'connection']

/**
 * Contribute one import row to General data management.
 * @param ctx - browser context carrying workspace and Session services.
 */
export function apply(ctx: ClientContext): void {
  const connection = ctx.get('connection') as ConnectionHandle
  if (!connection.isLoopback) return
  ctx.effect(() => ctx.locale.register('deepseekImport', { en }), 'deepseek-import: dictionaries')
  const t = ctx.locale.bind('deepseekImport')
  const actions = (): ImportInjected => ({
    limits: readLimits,
    upload: uploadArchive,
    account: importAccount,
    refreshSessions: () => ctx.sessions.refresh(),
    addWorkspace: async () => {
      const path = await ctx.workspaces.pickDirectory()
      return path === null ? null : ctx.workspaces.create({ path })
    },
  })
  ctx.slots.inject('settings.general.data.item', () => ctx.slots.register({
    name: 'settings.general.data.item', id: 'deepseek-chat-import', order: 92,
    locale: 'deepseekImport', label: () => t('title'), inject: actions,
  }, ImportRow))
}
