import { afterEach, describe, expect, it, vi } from 'vitest'
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { ClientContext } from '@hydraharness/harness-client-runtime/client'
import type { ConnectionHandle, DeepSeekAccountNotification, RpcResponse } from '@hydraharness/harness-api-remotes/client'
import type { ModelsSettingsState, ModelsSettingsStore } from '../src/client/store.ts'
import { installAccountNotices } from '../src/client/account-notices/install.ts'
import * as notificationController from '../src/client/account-notices/controller.ts'

afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks() })
const FLOW = 'deepseek-account-platform/default'
const notice: DeepSeekAccountNotification = { id: 'a' as DeepSeekAccountNotification['id'], createdAt: '2026-12-11', displayUntil: null, title: 'Notice', body: 'Body', actions: [] }
function success<T>(value: T): RpcResponse<T> { return { rpcId: 'notice-test' as never, result: { ok: true, value } } }

function bench(native = true, available = true, status: ModelsSettingsState['status'] = 'ready') {
  const controller = vi.spyOn(notificationController, 'createNotificationController')
  const state = createSnapshotStore<ModelsSettingsState>({ status, rows: [], namespaces: new Map(), error: null,
    credentialError: null, credentials: {}, writable: false, officialDeepSeekDeclined: false,
    authorization: { generation: 1, nativeDeepSeek: native, accountIdsByKey: { [FLOW]: ['current-account'] } } })
  const description = createSnapshotStore<{ value: object | undefined }>({ value: {} })
  const signals: AbortSignal[] = []
  const notifications = vi.fn(async (_payload: unknown, signal?: AbortSignal) => {
    if (signal !== undefined) signals.push(signal)
    return success({ notifications: [notice], nextPollAfterSeconds: 60 })
  })
  const events = new Map<string, Set<(...args: unknown[]) => void>>()
  const on = (name: string, callback: (...args: unknown[]) => void): (() => void) => {
    const listeners = events.get(name) ?? new Set()
    listeners.add(callback); events.set(name, listeners)
    return () => { listeners.delete(callback) }
  }
  const ctx = {
    locale: { getSnapshot: () => ({ active: 'vi' }) }, on,
    remote: { $on: on }, settingsScope: { bind: () => ({ getSnapshot: () => ({ value: { notificationPollIntervalMs: 600000 } }) }) },
  } as unknown as ClientContext
  const notificationContent = vi.fn<NonNullable<ConnectionHandle['api']['deepseekAccount']>['notificationContent']>(async () => success(notice))
  const notificationEvent = vi.fn<NonNullable<ConnectionHandle['api']['deepseekAccount']>['notificationEvent']>(async () => success(true))
  const accountApi = { notifications, notificationContent, notificationEvent }
  const config = createSnapshotStore<{ value: { notificationPollIntervalMs: number } | undefined }>({
    value: { notificationPollIntervalMs: 600000 },
  })
  ctx.settingsScope.bind = vi.fn(() => config) as unknown as ClientContext['settingsScope']['bind']
  const connection = { hostDescription: { getSnapshot: () => description.getSnapshot().value,
    subscribe: (listener: () => void) => description.subscribe(listener) },
  api: available ? { deepseekAccount: accountApi } : {},
  } as unknown as ConnectionHandle
  const load = vi.fn()
  const installed = installAccountNotices(ctx, connection, { store: state, load } as unknown as ModelsSettingsStore)
  const emit = (name: string, ...args: unknown[]): void => { for (const listener of events.get(name) ?? []) listener(...args) }
  const options = controller.mock.lastCall![0]
  return { installed, state, signals, description, notifications, emit, load,
    notificationContent, notificationEvent, connection, options, config }
}

describe('shared account notification ownership', () => {
  it('loads an idle inventory and withdraws cards on inventory errors or missing authorization', async () => {
    const b = bench(true, true, 'idle')
    expect(b.load).toHaveBeenCalledOnce()
    b.state.update((state) => { state.status = 'ready' })
    await vi.waitFor(() => { expect(b.installed.injected.hooks.notices.getSnapshot().notices).toEqual([notice]) })
    b.state.update((state) => { state.status = 'error' })
    expect(b.installed.injected.hooks.notices.getSnapshot().notices).toEqual([])
    b.state.update((state) => { state.status = 'ready'; delete state.authorization })
    expect(b.notifications).toHaveBeenCalledOnce()
    b.emit('connection/reset')
    b.installed.dispose()
  })

  it('uses the settings interval only before a server delay and falls back when settings are absent', () => {
    const b = bench()
    expect(b.options.pollIntervalMs()).toBe(600000)
    b.config.update((state) => { state.value = { notificationPollIntervalMs: 1234 } })
    expect(b.options.pollIntervalMs()).toBe(1234)
    b.config.update((state) => { state.value = undefined })
    expect(b.options.pollIntervalMs()).toBe(600000)
    b.installed.dispose()
  })

  it('routes display, action, dismissal, refresh and language through the current account', async () => {
    const b = bench()
    await vi.waitFor(() => { expect(b.installed.injected.hooks.notices.getSnapshot().notices).toEqual([notice]) })
    b.state.update((state) => { if (state.authorization) state.authorization.generation++ })
    expect(b.notifications).toHaveBeenCalledOnce()
    b.installed.injected.shown(notice.id)
    b.installed.injected.ctaClicked(notice.id)
    b.emit('locale/change', { active: 'en' })
    await vi.waitFor(() => { expect(b.notificationContent).toHaveBeenCalledOnce() })
    expect(b.notificationContent.mock.calls[0]).toEqual([
      { accountId: 'current-account', id: notice.id, client: { locale: 'en', timezoneOffsetSeconds: -new Date().getTimezoneOffset() * 60 } }, b.signals[0],
    ])
    b.installed.injected.dismiss(notice.id)
    expect(b.installed.injected.hooks.notices.getSnapshot().notices).toEqual([])
    expect(b.notificationEvent.mock.calls.map(call => (call[0] as { event: string }).event)).toEqual(['displayed', 'cta_clicked', 'dismissed'])
    b.installed.injected.refresh()
    await vi.waitFor(() => { expect(b.notifications).toHaveBeenCalledTimes(2) })
    b.installed.dispose()
    expect(await b.options.read('en')).toBeNull()
    expect(await b.options.readContent(notice.id, 'en')).toBeNull()
    expect(await b.options.reportEvent(notice.id, 'displayed')).toBe(false)
  })

  it('refuses an unavailable facade and discards results completed after connection reset', async () => {
    const b = bench()
    await Promise.resolve()
    delete b.connection.api.deepseekAccount
    expect(await b.options.read('en')).toBeNull()
    expect(await b.options.readContent(notice.id, 'en')).toBeNull()
    expect(await b.options.reportEvent(notice.id, 'displayed')).toBe(false)
    b.installed.dispose()
    const pending = bench()
    await Promise.resolve()
    const read = Promise.withResolvers<Awaited<ReturnType<typeof pending.notifications>>>()
    const content = Promise.withResolvers<Awaited<ReturnType<typeof pending.notificationContent>>>()
    const event = Promise.withResolvers<Awaited<ReturnType<typeof pending.notificationEvent>>>()
    pending.notifications.mockImplementationOnce(() => read.promise)
    pending.notificationContent.mockImplementationOnce(() => content.promise)
    pending.notificationEvent.mockImplementationOnce(() => event.promise)
    const calls = [pending.options.read('en'), pending.options.readContent(notice.id, 'en'), pending.options.reportEvent(notice.id, 'displayed')]
    pending.emit('connection/reset')
    read.resolve(success({ notifications: [notice], nextPollAfterSeconds: 60 }))
    content.resolve(success(notice))
    event.resolve(success(true))
    expect(await Promise.all(calls)).toEqual([null, null, false])
    expect(pending.installed.injected.hooks.notices.getSnapshot().notices).toEqual([])
    pending.installed.dispose()
  })

  it('propagates protocol rejection instead of returning notification data', async () => {
    const b = bench()
    await Promise.resolve()
    b.notifications.mockResolvedValueOnce({ rpcId: 'failure' as never,
      result: { ok: false, error: { code: 'internal', message: 'offline', details: {} } } })
    await expect(b.options.read('en')).rejects.toThrow('Account notification request failed.')
    b.installed.dispose()
    const inactive = bench(false)
    expect(inactive.options.pollIntervalMs()).toBe(600000)
    inactive.installed.dispose()
  })

  it('gates all notification requests on native inventory metadata and the optional facade', async () => {
    const legacy = bench(false)
    const missing = bench(true, false)
    await Promise.resolve()
    expect(legacy.notifications).not.toHaveBeenCalled()
    expect(missing.notifications).not.toHaveBeenCalled()
    expect(missing.load).not.toHaveBeenCalled()
    legacy.installed.dispose(); missing.installed.dispose()
  })

  it('keeps cards during ordinary loading, but fences credential reset until a new accepted inventory', async () => {
    const b = bench()
    await vi.waitFor(() => { expect(b.installed.injected.hooks.notices.getSnapshot().notices).toEqual([notice]) })
    expect(b.notifications).toHaveBeenCalledOnce()
    b.state.update((state) => { state.status = 'loading' })
    expect(b.installed.injected.hooks.notices.getSnapshot().notices).toEqual([notice])
    b.emit('credentials/record-updated', 'unrelated-provider/default')
    b.emit('credentials/reference-updated', 'UNRELATED_API_KEY')
    expect(b.signals[0]?.aborted).toBe(false)
    expect(b.notifications).toHaveBeenCalledOnce()
    b.emit('credentials/record-updated', FLOW)
    expect(b.signals[0]?.aborted).toBe(true)
    expect(b.installed.injected.hooks.notices.getSnapshot().notices).toEqual([])
    b.state.update((state) => { state.status = 'ready' })
    expect(b.notifications).toHaveBeenCalledOnce()
    b.state.update((state) => { if (state.authorization !== undefined) state.authorization.generation = 2 })
    await Promise.resolve()
    expect(b.notifications).toHaveBeenCalledTimes(2)
    b.installed.dispose()
    expect(b.signals[1]?.aborted).toBe(true)
  })

  it('withdraws cards and aborts work on connection loss and sign-out without dismissing', async () => {
    const b = bench()
    await vi.waitFor(() => { expect(b.installed.injected.hooks.notices.getSnapshot().notices).toEqual([notice]) })
    b.description.update((state) => { state.value = undefined })
    expect(b.signals[0]?.aborted).toBe(true)
    expect(b.installed.injected.hooks.notices.getSnapshot().notices).toEqual([])
    b.description.update((state) => { state.value = {} })
    b.state.update((state) => { if (state.authorization !== undefined) {
      state.authorization.generation = 2; state.authorization.accountIdsByKey = { [FLOW]: [] }
    } })
    expect(b.installed.injected.hooks.notices.getSnapshot().notices).toEqual([])
    expect(b.notifications).toHaveBeenCalledOnce()
    b.installed.dispose()
  })
})
