import { Context } from '@hydraharness/cordis'
import { expect, it, vi } from 'vitest'
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { SessionId } from '@hydraharness/harness-client-runtime/client'
import { apply } from '../src/client/index.ts'
import * as Host from '../src/index.ts'
import * as invariant from '../src/invariant.ts'
import type { DisableInjected, TeamModeInjected } from '../src/client/TeamMode.tsx'

it('owns per-root metadata across contributions, reset, scoped cleanup and targeted disable requests', async () => {
  const ctx = new Context()
  const specs = new Map<string, { inject: (id: SessionId) => TeamModeInjected & DisableInjected }>()
  const scopes = new Map<string, () => void>()
  const callbacks: (() => void)[] = []
  const call = vi.fn(async () => ({ ok: true, value: { enabled: true, tasks: [], hasUsedModel: false } }))
  const hostDescription = createSnapshotStore<{ capabilities?: { agentTeams?: boolean } } | null>({ capabilities: { agentTeams: true } })
  ctx.provide('connection', { rpc: { call }, hostDescription } as never)
  ctx.provide('locale', { register: () => vi.fn() } as never)
  ctx.provide('sessions', { subagentAddress: (id: string) => id === 'child' ? {} : undefined,
    list: { getSnapshot: () => ({ byId: { listed: { origin: 'subagent' } } }) },
    scope: (id: string) => id === 'unscoped' ? undefined : { effect: (run: () => () => void) => { scopes.set(id, run()) } },
  } as never)
  ctx.provide('slots', { inject: (_name: string, run: () => () => void) => { callbacks.push(run()) },
    register: (spec: { name: string; inject: (id: SessionId) => TeamModeInjected & DisableInjected }) => {
      specs.set(spec.name, spec); return () => { specs.delete(spec.name) }
    } } as never)
  const fiber = ctx.plugin({ apply: (owner: Context) => { apply(owner) } })
  await fiber
  const root = 'root' as SessionId
  const summary = specs.get('conversation.input.model.options')?.inject(root)
  const pane = specs.get('conversation.input.model.pane')?.inject(root)
  const board = specs.get('conversation.session.header.actions')?.inject(root)
  expect(summary?.hooks.capability).toBe(pane?.hooks.capability)
  expect(board?.hooks.capability).toBe(summary?.hooks.capability)
  expect(call).toHaveBeenCalledTimes(1)
  specs.get('conversation.input.model.options')?.inject('child' as SessionId)
  specs.get('conversation.input.model.options')?.inject('listed' as SessionId)
  specs.get('conversation.input.model.options')?.inject('unscoped' as SessionId)
  await vi.waitFor(() => { expect(call).toHaveBeenCalledTimes(2) })
  const overlay = specs.get('shell.overlay')?.inject(root)
  summary?.requestDisable()
  expect(overlay?.hooks.disableRequest.getSnapshot()).toBe(root)
  overlay?.cancel('other' as SessionId)
  expect(overlay?.hooks.disableRequest.getSnapshot()).toBe(root)
  overlay?.cancel(root)
  expect(overlay?.hooks.disableRequest.getSnapshot()).toBeNull()
  await overlay?.disable(root)
  await summary?.select(true)
  await summary?.probe()
  ctx.emit('connection/reset')
  await vi.waitFor(() => { expect(call.mock.calls.length).toBeGreaterThanOrEqual(9) })
  const beforeUnsupported = call.mock.calls.length
  for (const description of [null, {}, { capabilities: {} }, { capabilities: { agentTeams: false } }]) {
    hostDescription.set(description)
    await vi.waitFor(() => { expect(summary?.hooks.capability.getSnapshot().available).toBe(false) })
    expect(call).toHaveBeenCalledTimes(beforeUnsupported)
  }
  await expect(summary?.select(true)).rejects.toThrow('Team mode is unavailable')
  hostDescription.set({ capabilities: { agentTeams: true } })
  await vi.waitFor(() => { expect(summary?.hooks.capability.getSnapshot().available).toBe(true) })
  scopes.get(root)?.()
  const recreated = specs.get('conversation.input.model.options')?.inject(root)
  expect(recreated?.hooks.capability).not.toBe(summary?.hooks.capability)
  summary?.requestDisable()
  for (const dispose of callbacks) dispose()
  expect(specs.size).toBe(0)
  await fiber.dispose()
  expect(overlay?.hooks.disableRequest.getSnapshot()).toBeNull()
  await ctx.fiber.dispose()
})

it('keeps the Host entry inert and reserves package invariant ownership', async () => {
  expect(Host.name).toBe('client-ui-agent-team')
  Host.apply()
  const dispose = vi.fn()
  const register = vi.fn((_name: string, install: () => void) => { install(); return dispose })
  expect(await invariant.apply({ invariants: { register } } as never)).toBe(dispose)
  expect(register).toHaveBeenCalledWith('@hydraharness/harness-client-ui-agent-team', expect.any(Function))
})
