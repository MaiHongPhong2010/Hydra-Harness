import { Context } from '@hydraharness/cordis'
import { describe, expect, it, vi } from 'vitest'
import { SettingsNavigationService } from '../src/client/settings-navigation.ts'

function bench() {
  const ctx = new Context()
  const selectTarget = vi.fn().mockResolvedValue(undefined)
  const navigation = new SettingsNavigationService(ctx, { selectTarget })
  let available = false
  let connectorAccounts = false
  const listeners = new Set<() => void>()
  const detach = navigation.register({
    getSnapshot: () => ({ plugins: available, connectorAccounts }),
    subscribe: (listener) => { listeners.add(listener); return () => { listeners.delete(listener) } },
  })
  const publish = (next: boolean, accounts = false) => {
    available = next
    connectorAccounts = accounts
    for (const listener of listeners) listener()
  }
  return { navigation, selectTarget, detach, publish, listeners }
}

describe('settings navigation', () => {
  const destination = { section: 'plugins', tab: 'all' } as const

  it('requires the real catalog and follows dynamic availability and shell disposal', async () => {
    const b = bench()
    expect(b.navigation.availability.getSnapshot()).toEqual({ plugins: false, connectorAccounts: false })
    expect(await b.navigation.open({ ...destination, target: {} })).toBe(false)
    expect(b.selectTarget).not.toHaveBeenCalled()
    b.publish(true)
    expect(b.navigation.availability.getSnapshot()).toEqual({ plugins: true, connectorAccounts: false })
    expect(await b.navigation.open(destination)).toBe(true)
    expect(b.navigation.requests.getSnapshot()).toEqual({ ...destination, id: 1 })
    b.publish(false)
    expect(await b.navigation.open(destination)).toBe(false)
    b.detach()
    expect(b.navigation.requests.getSnapshot()).toBeNull()
    expect(b.navigation.availability.getSnapshot()).toEqual({ plugins: false, connectorAccounts: false })
  })

  it('rejects a second mounted shell and permits replacement after idempotent detachment', () => {
    const b = bench()
    const source = { getSnapshot: () => ({ plugins: true, connectorAccounts: true }), subscribe: vi.fn(() => vi.fn()) }
    expect(() => b.navigation.register(source)).toThrow('Settings navigation already has a shell')
    b.detach()
    const detachReplacement = b.navigation.register(source)
    b.detach()
    expect(b.navigation.availability.getSnapshot().plugins).toBe(true)
    detachReplacement()
    expect(b.navigation.availability.getSnapshot().plugins).toBe(false)
  })

  it('opens connector accounts independently of the catalog and selects global settings', async () => {
    const b = bench()
    const accounts = { section: 'plugins', tab: 'connector-accounts', target: {} } as const
    b.publish(false, true)
    expect(b.navigation.availability.getSnapshot()).toEqual({ plugins: false, connectorAccounts: true })
    expect(await b.navigation.open(accounts)).toBe(true)
    expect(b.selectTarget).toHaveBeenLastCalledWith({})
    expect(b.navigation.requests.getSnapshot()).toEqual({ section: 'plugins', tab: 'connector-accounts', id: 1 })
    expect(await b.navigation.open(destination)).toBe(false)
    expect(b.navigation.requests.getSnapshot()?.tab).toBe('connector-accounts')
    b.selectTarget.mockClear()
    expect(await b.navigation.open({ ...accounts, target: { workspaceId: 'project' as never } })).toBe(false)
    expect(b.selectTarget).not.toHaveBeenCalled()
    expect(await b.navigation.open({ section: 'plugins', tab: 'connector-accounts' })).toBe(true)
    expect(b.selectTarget).toHaveBeenCalledExactlyOnceWith({})
    b.detach()
    expect(b.listeners.size).toBe(0)
    expect(b.navigation.availability.getSnapshot()).toEqual({ plugins: false, connectorAccounts: false })
  })

  it('does not replace connector-account navigation with another mounted tab', async () => {
    const b = bench()
    b.publish(true)
    expect(await b.navigation.open({ section: 'plugins', tab: 'connector-accounts', target: {} })).toBe(false)
    expect(b.selectTarget).not.toHaveBeenCalled()
    expect(b.navigation.requests.getSnapshot()).toBeNull()
    b.publish(true, true)
    const pending = Promise.withResolvers<undefined>()
    b.selectTarget.mockReturnValueOnce(pending.promise)
    const opening = b.navigation.open({ section: 'plugins', tab: 'connector-accounts', target: {} })
    b.publish(true, false)
    pending.resolve(undefined)
    expect(await opening).toBe(false)
    expect(b.navigation.requests.getSnapshot()).toBeNull()
    b.detach()
  })

  it('withdraws navigation capability when the settings provider is disposed', async () => {
    const ctx = new Context()
    let service: SettingsNavigationService | undefined
    const fiber = ctx.plugin({ apply(scope: Context) { service = new SettingsNavigationService(scope, { selectTarget: vi.fn() }) } })
    await fiber.await()
    const navigation = service
    if (navigation === undefined) throw new Error('The settings provider did not mount')
    const update = { current: () => {} }
    const stop = vi.fn()
    const getSnapshot = () => ({ plugins: true, connectorAccounts: true })
    const detach = navigation.register({
      getSnapshot,
      subscribe: (listener) => {
        update.current = listener
        return stop
      },
    })
    await fiber.dispose()
    expect(stop).toHaveBeenCalledOnce()
    update.current()
    expect(navigation.availability.getSnapshot()).toEqual({ plugins: false, connectorAccounts: false })
    expect(await navigation.open(destination)).toBe(false)
    expect(() => navigation.register({ getSnapshot, subscribe: () => () => {} })).toThrow('Settings navigation is disposed')
    detach()
    expect(stop).toHaveBeenCalledOnce()
  })

  it('preserves an omitted document and selects explicit global or workspace documents first', async () => {
    const b = bench()
    b.publish(true)
    await b.navigation.open(destination)
    expect(b.selectTarget).not.toHaveBeenCalled()
    const pending = Promise.withResolvers<undefined>()
    b.selectTarget.mockReturnValueOnce(pending.promise)
    const opening = b.navigation.open({ ...destination, target: { workspaceId: 'project' as never, layer: 'shared' } })
    expect(b.selectTarget).toHaveBeenLastCalledWith({ workspaceId: 'project', layer: 'shared' })
    expect(b.navigation.requests.getSnapshot()?.id).toBe(1)
    pending.resolve(undefined)
    expect(await opening).toBe(true)
    await b.navigation.open({ ...destination, target: {} })
    expect(b.selectTarget).toHaveBeenLastCalledWith({})
    expect(b.navigation.requests.getSnapshot()?.id).toBe(3)
    b.detach()
  })

  it('abandons a pending navigation when its shell disappears or a newer gesture wins', async () => {
    const b = bench()
    b.publish(true)
    const pending = Promise.withResolvers<undefined>()
    b.selectTarget.mockReturnValueOnce(pending.promise)
    const old = b.navigation.open({ ...destination, target: {} })
    expect(await b.navigation.open(destination)).toBe(true)
    pending.resolve(undefined)
    expect(await old).toBe(false)
    const next = Promise.withResolvers<undefined>()
    b.selectTarget.mockReturnValueOnce(next.promise)
    const detached = b.navigation.open({ ...destination, target: {} })
    b.detach()
    next.resolve(undefined)
    expect(await detached).toBe(false)
    expect(b.navigation.requests.getSnapshot()).toBeNull()
  })
})
