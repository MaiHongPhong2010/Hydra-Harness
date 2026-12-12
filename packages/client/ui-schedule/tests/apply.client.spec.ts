import { Context } from '@hydraharness/cordis'
import { expect, it, vi } from 'vitest'
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import { apply } from '../src/client/index.ts'
import * as Host from '../src/index.ts'
import * as invariant from '../src/invariant.ts'
import type { ManagerInjected } from '../src/client/ScheduleManager.tsx'

it('shares one catalog across deferred entries, refreshes from remote events and removes contributions on disposal', async () => {
  const ctx = new Context()
  const hostDescription = createSnapshotStore<{ capabilities?: { schedule?: boolean } } | null>({ capabilities: { schedule: true } })
  ctx.provide('connection', { hostDescription } as never)
  const rows = new Map<string, { inject: () => ManagerInjected }>()
  const removals: (() => void)[] = []
  const remote: { changed?: () => void } = {}
  const locale = vi.fn(() => vi.fn())
  const open = vi.fn()
  ctx.provide('slots', { inject: (_name: string, run: () => () => void) => { removals.push(run()) },
    register: (spec: { name: string; inject: () => ManagerInjected }) => {
      rows.set(spec.name, spec); return () => { rows.delete(spec.name) }
    } } as never)
  ctx.provide('sessions', { open } as never)
  ctx.provide('locale', { register: locale } as never)
  ctx.provide('remote', { $on: (_name: string, run: () => void) => { remote.changed = run; return vi.fn() } } as never)
  let supported = true
  const fetch = vi.fn(async (_url: string, init: RequestInit) => {
    if (typeof init.body !== 'string') throw new Error('Expected JSON request body')
    const request = JSON.parse(init.body) as { rpcId: string; method: string }
    return { ok: true, json: async () => ({ type: 'server-response', rpcId: request.rpcId,
      result: { ok: true, value: request.method === 'schedule.deliveryLimits' ? supported ? {} : null : [] } }) }
  })
  vi.stubGlobal('fetch', fetch)
  const fiber = ctx.plugin({ apply: (owner: Context) => { apply(owner) } })
  await fiber
  await vi.waitFor(() => { expect(fetch).toHaveBeenCalledTimes(2) })
  expect(rows.size).toBe(2)
  const first = rows.get('conversation.session.header.actions')?.inject()
  const second = rows.get('sidebar.footer.action')?.inject()
  expect(first?.hooks.catalog).toBe(second?.hooks.catalog)
  first?.openConversation('a')
  expect(open).toHaveBeenCalledWith('a')
  remote.changed?.()
  await vi.waitFor(() => { expect(fetch).toHaveBeenCalledTimes(3) })
  supported = false
  ctx.emit('connection/reset')
  await vi.waitFor(() => { expect(first?.hooks.catalog.getSnapshot().available).toBe(false) })
  expect(fetch).toHaveBeenCalledTimes(4)
  for (const description of [null, {}, { capabilities: {} }, { capabilities: { schedule: false } }]) {
    hostDescription.set(description)
    await vi.waitFor(() => { expect(first?.hooks.catalog.getSnapshot().available).toBe(false) })
    expect(fetch).toHaveBeenCalledTimes(4)
  }
  await expect(first?.controller.mutate('create', {})).rejects.toThrow('Schedule is unavailable')
  supported = true
  hostDescription.set({ capabilities: { schedule: true } })
  await vi.waitFor(() => { expect(first?.hooks.catalog.getSnapshot().available).toBe(true) })
  await vi.waitFor(() => { expect(fetch).toHaveBeenCalledTimes(6) })
  for (const dispose of removals) dispose()
  expect(rows.size).toBe(0)
  await fiber.dispose()
  await ctx.fiber.dispose()
  vi.unstubAllGlobals()
})

it('keeps the Host entry inert and reserves its package invariant ownership', async () => {
  Host.apply()
  const dispose = vi.fn()
  const register = vi.fn((_name: string, install: () => void) => { install(); return dispose })
  expect(await invariant.apply({ invariants: { register } } as never)).toBe(dispose)
  expect(register).toHaveBeenCalledWith('@hydraharness/harness-client-ui-schedule', expect.any(Function))
})
