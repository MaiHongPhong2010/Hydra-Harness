import { afterEach, describe, expect, it, vi } from 'vitest'
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { ClientContext } from '@hydraharness/harness-client-runtime/client'
import type { ConnectionHandle, DeepSeekAccountNotification, RpcResponse } from '@hydraharness/harness-api-remotes/client'
import type { ModelsSettingsState, ModelsSettingsStore } from '../src/client/store.ts'
import { installAccountNotices } from '../src/client/account-notices/install.ts'

afterEach(() => { vi.useRealTimers() })
const FLOW = 'deepseek-account-platform/default'
const notice: DeepSeekAccountNotification = { id: 'a' as DeepSeekAccountNotification['id'], createdAt: '2026-12-11', displayUntil: null, title: 'Notice', body: 'Body', actions: [] }
function success<T>(value: T): RpcResponse<T> { return { rpcId: 'notice-test' as never, result: { ok: true, value } } }

function bench(native = true, available = true) {
  const state = createSnapshotStore<ModelsSettingsState>({ status: 'ready', rows: [], namespaces: new Map(), error: null,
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
  const connection = { hostDescription: { getSnapshot: () => description.getSnapshot().value,
    subscribe: (listener: () => void) => description.subscribe(listener) },
  api: available ? { deepseekAccount: { notifications,
    notificationContent: async () => success(notice), notificationEvent: async () => success(true) } } : {},
  } as unknown as ConnectionHandle
  const load = vi.fn()
  const installed = installAccountNotices(ctx, connection, { store: state, load } as unknown as ModelsSettingsStore)
  const emit = (name: string, ...args: unknown[]): void => { for (const listener of events.get(name) ?? []) listener(...args) }
  return { installed, state, signals, description, notifications, emit, load }
}

describe('shared account notification ownership', () => {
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
