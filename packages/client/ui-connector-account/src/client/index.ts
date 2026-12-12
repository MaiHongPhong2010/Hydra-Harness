/** Local connector account settings contribution. */
import type { ClientContext } from '@hydraharness/harness-client-runtime/client'
import type { ConnectionHandle } from '@hydraharness/harness-client-connection/client'
import type {} from '@hydraharness/harness-client-locale/client'
import type {} from '@hydraharness/harness-client-ui-settings/client'
import { AccountsTab, type AccountsInjected } from './AccountsTab.tsx'
import { AccountsController } from './controller.ts'
import { api } from './api.ts'
import { en, type AccountKey } from './locales.ts'

declare module '@hydraharness/harness-client-ui-slots' {
  interface LocaleNamespaceMap {
    /** Connector account labels and operation results. */
    connectorAccounts: AccountKey
  }
}

/** Services required by the local account tab. */
export const inject = ['slots', 'locale', 'connection']

/**
 * Mount account controls while the local Host has registered connectors.
 * @param ctx - browser plugin context with the Plugins tab slot.
 */
export function apply(ctx: ClientContext): void {
  if (!(ctx.get('connection') as ConnectionHandle).isLoopback) return
  ctx.effect(() => ctx.locale.register('connectorAccounts', { en }), 'connector-account: dictionaries')
  const controller = new AccountsController(api)
  const t = ctx.locale.bind('connectorAccounts')
  const desktop = globalThis as {
    hydraDesktop?: { openExternal?: (url: string) => Promise<void> }
    hydraOpenExternal?: (url: string) => Promise<void>
  }
  const openExternal = desktop.hydraDesktop?.openExternal ?? desktop.hydraOpenExternal
  const face: AccountsInjected = {
    hooks: { accounts: controller.state },
    start: (id, operation, confirmed) => controller.start(id, operation, confirmed),
    cancel: (id, operationId) => controller.cancel(id, operationId),
    refresh: () => controller.refresh(),
    setVisible: (visible) => { controller.setVisible(visible) },
    ...(openExternal === undefined ? {} : { openExternal }),
  }
  ctx.effect(() => {
    let withdraw: (() => void) | undefined
    const sync = (): void => {
      if (controller.state.getSnapshot().accounts.length > 0) {
        withdraw ??= ctx.slots.inject('settings.plugins.tab', () => ctx.slots.register({
          name: 'settings.plugins.tab', id: 'connector-accounts', order: 65,
          locale: 'connectorAccounts', label: () => t('tab'), inject: () => face,
        }, AccountsTab))
      } else {
        withdraw?.()
        withdraw = undefined
      }
    }
    const stop = controller.state.subscribe(sync)
    const changed = (): void => { void controller.refreshAfterChange() }
    window.addEventListener('hydra:connector-accounts-changed', changed)
    controller.follow()
    return () => {
      window.removeEventListener('hydra:connector-accounts-changed', changed)
      stop()
      withdraw?.()
      controller.dispose()
    }
  }, 'connector-account: registration and requests')
}
