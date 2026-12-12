/** Account notification ownership follows the Models page's accepted authorization inventory. */
import type { ClientContext, SettingsScope } from '@hydraharness/harness-client-runtime/client'
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { ConnectionHandle, DeepSeekAccountClientMetadata, RpcResponse } from '@hydraharness/harness-api-remotes/client'
import type { ModelsSettingsStore } from '../store.ts'
import type { AccountNoticesInjected } from './AccountNotices.tsx'
import { createNotificationController } from './controller.ts'

/** The pinned initial interval applies only before a successful server-supplied delay. */
const ABSENT_POLL_INTERVAL_MS = 600_000
const FLOW = 'deepseek-account-platform/default'

/**
 * Attach notifications to existing account and connection observations.
 * @param ctx - Models plugin context.
 * @param connection - existing browser transport.
 * @param models - shared provider and authorization join.
 * @returns injected presentation actions and complete lifecycle disposal.
 */
export function installAccountNotices(ctx: ClientContext, connection: ConnectionHandle, models: ModelsSettingsStore): {
  injected: AccountNoticesInjected
  dispose: () => void
} {
  const store = createSnapshotStore<{ notices: readonly import('./controller.ts').AccountNotice[] }>({ notices: [] })
  let identity: { accountId: string; abort: AbortController } | undefined
  let minimumGeneration = 0
  let config: SettingsScope<{ notificationPollIntervalMs: number }> | undefined
  const client = (locale: string): DeepSeekAccountClientMetadata => ({
    locale, timezoneOffsetSeconds: -new Date().getTimezoneOffset() * 60,
  })
  const unwrap = <T>(response: RpcResponse<T>): T => {
    if (!response.result.ok) throw new Error('Account notification request failed.')
    return response.result.value
  }
  const controller = createNotificationController({
    locale: ctx.locale.getSnapshot().active,
    pollIntervalMs: () => config?.getSnapshot().value?.notificationPollIntervalMs ?? ABSENT_POLL_INTERVAL_MS,
    async read(locale) {
      const owner = identity
      const api = connection.api.deepseekAccount
      if (owner === undefined || api === undefined) return null
      const result = await api.notifications({ accountId: owner.accountId, client: client(locale) }, owner.abort.signal)
      return identity === owner ? unwrap(result) : null
    },
    async readContent(id, locale) {
      const owner = identity
      const api = connection.api.deepseekAccount
      if (owner === undefined || api === undefined) return null
      const result = await api.notificationContent({ accountId: owner.accountId, id, client: client(locale) }, owner.abort.signal)
      return identity === owner ? unwrap(result) : null
    },
    async reportEvent(id, event) {
      const owner = identity
      const api = connection.api.deepseekAccount
      if (owner === undefined || api === undefined) return false
      const result = await api.notificationEvent({ accountId: owner.accountId, id, event,
        client: client(ctx.locale.getSnapshot().active) }, owner.abort.signal)
      return identity === owner ? unwrap(result) : false
    },
    publish: (notices) => { store.update((state) => { state.notices = notices }) },
  })
  const end = (): void => {
    identity?.abort.abort()
    identity = undefined
    controller.end()
  }
  const reconcile = (): void => {
    const state = models.store.getSnapshot()
    if (state.status === 'error' || connection.hostDescription.getSnapshot() === undefined) { end(); return }
    if (state.status !== 'ready') return
    const auth = state.authorization
    if (auth === undefined) { end(); return }
    if (auth.generation < minimumGeneration) return
    const accountId = auth.nativeDeepSeek ? auth.accountIdsByKey[FLOW]?.[0] : undefined
    if (accountId === undefined || connection.api.deepseekAccount === undefined) { end(); return }
    if (identity?.accountId === accountId) return
    end()
    config ??= ctx.settingsScope.bind({ namespace: 'deepseek-account' })
    identity = { accountId, abort: new AbortController() }
    controller.begin()
  }
  const reset = (): void => {
    minimumGeneration = (models.store.getSnapshot().authorization?.generation ?? 0) + 1
    end()
  }
  const injected: AccountNoticesInjected = {
    hooks: { notices: store },
    shown: (id) => { controller.shown(id) },
    ctaClicked: (id) => { controller.ctaClicked(id) },
    dismiss: (id) => { controller.dismiss(id) },
    refresh: () => { void controller.refresh() },
  }
  if (connection.api.deepseekAccount === undefined) return { injected, dispose: end }
  const stops = [
    models.store.subscribe(reconcile),
    connection.hostDescription.subscribe(() => { if (connection.hostDescription.getSnapshot() === undefined) reset(); else reconcile() }),
    ctx.remote.$on('credentials/record-updated', (key) => { if (key === FLOW) reset() }),
    ctx.on('connection/reset', reset),
    ctx.on('locale/change', (snapshot) => { void controller.setLocale(snapshot.active) }),
  ]
  reconcile()
  if (models.store.getSnapshot().status === 'idle') void models.load()
  return {
    injected,
    dispose: () => { for (const stop of stops) stop(); end() },
  }
}
