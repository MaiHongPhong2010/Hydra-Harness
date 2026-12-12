/** Workspace preset defaults, staged picks, and late acknowledgements. */
import { expect, it, vi } from 'vitest'
import type { SessionId, SettingsNamespaceView, SettingsTarget } from '@hydraharness/harness-api-remotes/client'
import { SettingsDescribeMirror } from '@hydraharness/harness-client-ui-settings/src/client/settings-mirror.ts'
import { AgentPresetSettingsController } from '../src/client/settings-store.ts'
import { AgentPresetSectionController } from '../src/client/section-store.ts'
import { AgentPresetSeatController } from '../src/client/seat-store.ts'

it.each(['accepted', 'business-error', 'transport-error', 'read-only'] as const)('resets the addressed override: %s', async (outcome) => {
  const target: SettingsTarget = { workspaceId: 'project' as never, layer: 'shared' }
  let namespace: SettingsNamespaceView = { ...target, ns: 'agent-presets', schema: {}, value: { default: 'local' },
    user: { default: 'local' }, applies: 'live', secrets: [], revision: 3 }
  const mutate = vi.fn(async () => {
    if (outcome === 'transport-error') throw new Error('Connection closed')
    if (outcome === 'business-error') return { rpcId: 'r', result: {
      ok: false, error: { code: 'internal', message: 'Write refused', details: {} },
    } }
    namespace = { ...namespace, value: { default: 'standard' }, user: {}, revision: 4 }
    return { rpcId: 'r', result: { ok: true, value: namespace } }
  })
  const api = { agentPresets: { list: async () => ({ rpcId: 'r', result: { ok: true, value: {
    presets: [{ id: 'standard', trust: 'system', isDefault: true }, { id: 'local', trust: 'user', isDefault: false }],
  } } }) }, settings: { mutate, describe: async () => ({ rpcId: 'r', result: { ok: true, value: {
    ...target, writable: outcome !== 'read-only', namespaces: [namespace],
  } } }) } } as never
  const controller = new AgentPresetSettingsController(api, new SettingsDescribeMirror(api, 'host', target))
  await controller.reset()
  expect(mutate).not.toHaveBeenCalled()
  await controller.load()
  expect(controller.store.getSnapshot()).toMatchObject({ currentValue: 'local', overridden: true })
  await controller.reset()
  if (outcome === 'read-only') { expect(mutate).not.toHaveBeenCalled(); return }
  expect(mutate).toHaveBeenCalledExactlyOnceWith({ ...target, ns: 'agent-presets', expectedRevision: 3,
    ops: [{ op: 'unset', path: ['default'] }] })
  expect(controller.store.getSnapshot()).toMatchObject(outcome === 'accepted'
    ? { status: 'ready', currentValue: 'standard', overridden: false, error: null }
    : { status: 'ready', currentValue: 'local', error: outcome === 'business-error' ? 'Write refused' : 'Connection closed' })
})

it.each(['resolve', 'reject'] as const)('ignores a roster settling after its workspace target changes: %s', async (outcome) => {
  let target: SettingsTarget = { workspaceId: 'a' as never }
  const pending = Promise.withResolvers<{ result: { ok: true; value: { presets: [] } } }>()
  const seat = new AgentPresetSeatController({ agentPresets: { list: () => pending.promise } } as never,
    () => undefined, undefined, () => target)
  const loading = seat.load()
  target = { workspaceId: 'b' as never }
  if (outcome === 'resolve') pending.resolve({ result: { ok: true, value: { presets: [] } } })
  else pending.reject(new Error('Old workspace disconnected'))
  await loading
  expect(seat.store.getSnapshot()).toMatchObject({ current: '', options: [], error: null })
})

it('keeps a new workspace stage when an earlier selection rejects', async () => {
  let target: SettingsTarget = { workspaceId: 'a' as never }
  const pending = Promise.withResolvers<never>()
  const seat = new AgentPresetSeatController({ agentPresets: { select: () => pending.promise } } as never,
    () => ({ id: 'sa' as SessionId, blank: true, agentPreset: 'standard' }), undefined, () => target)
  const selecting = seat.select('first')
  target = { workspaceId: 'b' as never }
  seat.stage('second')
  pending.reject(new Error('Old selection disconnected'))
  await selecting
  expect(seat.store.getSnapshot()).toMatchObject({ current: 'second', error: null, busy: false })
})

it('shows and writes the shared default when local sessions use another preset', async () => {
  const target: SettingsTarget = { workspaceId: 'a' as never, layer: 'shared' }
  let namespace: SettingsNamespaceView = { ...target, ns: 'agent-presets', schema: {}, value: { default: 'standard' },
    user: { default: 'standard' }, applies: 'live', secrets: [], revision: 1 }
  const list = vi.fn(async () => ({ rpcId: 'r', result: { ok: true, value: {
    presets: [{ id: 'standard', trust: 'system', isDefault: false }, { id: 'project', trust: 'user', isDefault: true }],
    authorable: true, hasDocument: false,
  } } }))
  const update = vi.fn(async (request: { patch: { default: string } }) => {
    namespace = { ...namespace, value: request.patch, user: request.patch, revision: 2 }
    return { rpcId: 'r', result: { ok: true, value: namespace } }
  })
  const api = { agentPresets: { list }, settings: { update,
    describe: async () => ({ rpcId: 'r', result: { ok: true, value: { ...target, writable: true, hasDocument: true, namespaces: [namespace] } } }) } } as never
  const mirror = new SettingsDescribeMirror(api, 'host', target)
  const row = new AgentPresetSettingsController(api, mirror)
  const section = new AgentPresetSectionController(api, undefined, target, mirror)
  await Promise.all([row.load(), section.load()])
  expect(row.store.getSnapshot().currentValue).toBe('standard')
  expect(section.store.getSnapshot().rows.find(preset => preset.isDefault)?.id).toBe('standard')
  await row.select('project')
  expect(update).toHaveBeenCalledWith({ ...target, ns: 'agent-presets', patch: { default: 'project' } })
  expect(row.store.getSnapshot().currentValue).toBe('project')
})

it('loads each workspace roster and retains a new stage while an earlier apply settles', async () => {
  let target: SettingsTarget = { workspaceId: 'a' as never, layer: 'local' }
  let session = { id: 'sa' as never, blank: true, agentPreset: 'default-a' }
  const pending = Promise.withResolvers<{ rpcId: string; result: { ok: true; value: { agentPreset: string } } }>()
  const list = vi.fn(async (request: SettingsTarget) => ({ rpcId: 'r', result: { ok: true, value: {
    presets: [{ id: `default-${request.workspaceId}`, trust: 'user', isDefault: true }],
  } } }))
  const applied = vi.fn()
  const seat = new AgentPresetSeatController({ agentPresets: { list, select: () => pending.promise } } as never,
    () => session, applied, () => target)
  await seat.load()
  const applying = seat.select('custom-a')
  target = { workspaceId: 'b' as never, layer: 'local' }
  session = { id: 'sb' as never, blank: true, agentPreset: 'default-b' }
  await seat.load()
  seat.stage('custom-b')
  pending.resolve({ rpcId: 'r', result: { ok: true, value: { agentPreset: 'custom-a' } } })
  await applying
  expect(list).toHaveBeenNthCalledWith(1, { workspaceId: 'a', layer: 'local' })
  expect(list).toHaveBeenNthCalledWith(2, { workspaceId: 'b', layer: 'local' })
  expect(seat.store.getSnapshot()).toMatchObject({ current: 'custom-b', busy: false })
  expect(applied).toHaveBeenCalledWith('sa', 'custom-a')
})
