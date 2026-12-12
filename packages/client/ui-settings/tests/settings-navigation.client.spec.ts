import { Context } from '@hydraharness/cordis'
import { describe, expect, it, vi } from 'vitest'
import { SettingsNavigationService } from '../src/client/settings-navigation.ts'

function bench() {
  const ctx = new Context()
  const selectTarget = vi.fn().mockResolvedValue(undefined)
  const navigation = new SettingsNavigationService(ctx, { selectTarget })
  let available = false
  const listeners = new Set<() => void>()
  const detach = navigation.register({
    getSnapshot: () => available,
    subscribe: (listener) => { listeners.add(listener); return () => { listeners.delete(listener) } },
  })
  const publish = (next: boolean) => { available = next; for (const listener of listeners) listener() }
  return { navigation, selectTarget, detach, publish }
}

describe('settings navigation', () => {
  const destination = { section: 'plugins', tab: 'all' } as const

  it('requires the real catalog and follows dynamic availability and shell disposal', async () => {
    const b = bench()
    expect(b.navigation.availability.getSnapshot()).toEqual({ plugins: false })
    expect(await b.navigation.open({ ...destination, target: {} })).toBe(false)
    expect(b.selectTarget).not.toHaveBeenCalled()
    b.publish(true)
    expect(b.navigation.availability.getSnapshot()).toEqual({ plugins: true })
    expect(await b.navigation.open(destination)).toBe(true)
    expect(b.navigation.requests.getSnapshot()).toEqual({ ...destination, id: 1 })
    b.publish(false)
    expect(await b.navigation.open(destination)).toBe(false)
    b.detach()
    expect(b.navigation.requests.getSnapshot()).toBeNull()
    expect(b.navigation.availability.getSnapshot()).toEqual({ plugins: false })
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
