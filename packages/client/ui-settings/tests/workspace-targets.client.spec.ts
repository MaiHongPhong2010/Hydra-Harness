/** Targeted settings reads and writes retain their addressed workspace. */
import { Context } from '@hydraharness/cordis'
import { describe, expect, it, vi } from 'vitest'
import type { RpcResponse, SettingsNamespaceView, WorkspaceId } from '@hydraharness/harness-api-remotes/client'
import { SettingsScopeBinder } from '../src/client/settings-scope.ts'
import { SettingsDescribeMirror, type SettingsDescribeView, type SettingsTarget } from '../src/client/settings-mirror.ts'
import { SettingsSchemaService } from '../src/client/schema.ts'

const workspaceA = 'workspace-a' as WorkspaceId
const workspaceB = 'workspace-b' as WorkspaceId
const response = <T>(value: T): RpcResponse<T> => ({ rpcId: 'target-test' as never, result: { ok: true, value } })
const row = (target: SettingsTarget, value = target.workspaceId ?? 'global', revision = 0): SettingsNamespaceView => ({
  ...target, ns: 'agent-presets', schema: {}, value: { default: value }, applies: 'live', secrets: [], revision,
})

function bench(isLoopback = true) {
  const trusted = new Map<WorkspaceId, boolean>()
  const describeCall = vi.fn(async (target: SettingsTarget): Promise<RpcResponse<SettingsDescribeView>> => response({
    ...target, ...target.workspaceId === undefined ? {} : { trusted: trusted.get(target.workspaceId) ?? false },
    writable: true, hasDocument: true, namespaces: [row(target)],
  }))
  const mutate = vi.fn(async (request: SettingsTarget & { ops: { value?: unknown }[] }) =>
    response(row(request, String(request.ops[0]?.value), 1)))
  const trust = vi.fn(async (request: SettingsTarget & { trusted: boolean }) => {
    if (request.workspaceId !== undefined) trusted.set(request.workspaceId, request.trusted)
    return response({ ...request, hasProjectConfig: true, trustDecided: true })
  })
  const api = { settings: { describe: describeCall, mutate, setWorkspaceTrust: trust } }
  const ctx = new Context()
  ctx.provide('connection', { api, isLoopback } as never)
  const mirror = new SettingsDescribeMirror(api as never)
  const binder = new SettingsScopeBinder(ctx, { mirror, schema: new SettingsSchemaService(ctx) })
  return { ctx, binder, describeCall, mutate, trust }
}

describe('workspace settings targets', () => {
  it('exposes a live selected-document reader and applies acknowledgements to their addressed cache', async () => {
    const { ctx, binder, mutate } = bench()
    const selected = binder.describe('selected')
    binder.describe({ workspaceId: workspaceB })
    const changed = vi.fn()
    const off = selected.subscribe(changed)
    expect(selected.target).toEqual({})
    await selected.ensure()
    selected.acceptView(row({}, 'global accepted', 1))
    expect(selected.getSnapshot().view?.namespaces[0]?.value).toEqual({ default: 'global accepted' })
    await binder.selectTarget({ workspaceId: workspaceA })
    await binder.selectTarget({ workspaceId: workspaceA })
    expect(selected.target).toEqual({ workspaceId: workspaceA, layer: 'local' })
    selected.acceptView(row({ workspaceId: workspaceA }, 'local accepted', 2))
    // A missing layer cannot replace an explicitly addressed local view.
    expect(binder.describe({ workspaceId: workspaceA }).getSnapshot().view?.namespaces[0]?.value).toEqual({ default: workspaceA })
    selected.acceptView(row({ workspaceId: workspaceA, layer: 'local' }, 'local accepted', 2))
    expect(selected.getSnapshot().view?.namespaces[0]?.value).toEqual({ default: 'local accepted' })
    const scope = binder.bind({ namespace: 'agent-presets' }, 'selected')
    const offScope = scope.subscribe(vi.fn())
    await scope.unset('default')
    expect(mutate).toHaveBeenCalledWith({ workspaceId: workspaceA, layer: 'local', ns: 'agent-presets', expectedRevision: 2,
      ops: [{ op: 'unset', path: ['default'] }] })
    expect(changed).toHaveBeenCalled()
    offScope()
    off()
    await binder.selectTarget({})
    expect(selected.target).toEqual({})
    await ctx.fiber.dispose()
  })

  it('keeps workspace settings unavailable in a remote browser without issuing RPCs', async () => {
    const { binder, describeCall, mutate } = bench(false)
    await binder.selectTarget({ workspaceId: workspaceA })
    const scope = binder.bind({ namespace: 'agent-presets' }, 'selected')
    await scope.set('default', 'refused')
    await scope.unset('default')
    expect(scope.getSnapshot()).toMatchObject({ mode: 'memory', status: 'unavailable', writable: false })
    expect(describeCall).not.toHaveBeenCalled()
    expect(mutate).not.toHaveBeenCalled()
  })

  it('persists trust for the selected workspace and leaves a global document alone', async () => {
    const { binder, trust } = bench()
    await binder.setWorkspaceTrust(true)
    expect(trust).not.toHaveBeenCalled()
    await binder.selectTarget({ workspaceId: workspaceA })
    await binder.setWorkspaceTrust(true)
    expect(trust).toHaveBeenCalledExactlyOnceWith({ workspaceId: workspaceA, trusted: true })
    expect(binder.selection().getSnapshot()).toMatchObject({ trusted: true, loading: false, error: null })
  })

  it('reports a refused trust write and ignores a late failure after the selection moves', async () => {
    const { binder, trust } = bench()
    await binder.selectTarget({ workspaceId: workspaceA })
    trust.mockResolvedValueOnce({ rpcId: 'refused' as never, result: { ok: false,
      error: { code: 'internal', message: 'Trust refused', details: {} } } })
    await binder.setWorkspaceTrust(true)
    expect(binder.selection().getSnapshot().error).toBe('Trust refused')
    trust.mockRejectedValueOnce('Connection closed')
    await binder.setWorkspaceTrust(true)
    expect(binder.selection().getSnapshot().error).toBe('Connection closed')
    const pending = Promise.withResolvers<never>()
    trust.mockReturnValueOnce(pending.promise)
    const saving = binder.setWorkspaceTrust(true)
    await binder.selectTarget({ workspaceId: workspaceB })
    pending.reject(new Error('Old workspace failed'))
    await saving
    expect(binder.selection().getSnapshot()).toMatchObject({ target: { workspaceId: workspaceB }, loading: false, error: null })
  })

  it.each([{ workspaceId: workspaceB, layer: 'local' }, { workspaceId: workspaceA, layer: 'shared' }] as const)(
    'refuses a describe answer for another document: %o', async (wrong) => {
      const { binder, describeCall } = bench()
      describeCall.mockResolvedValueOnce(response({ ...wrong, writable: true, hasDocument: true, namespaces: [row(wrong)] }))
      await binder.selectTarget({ workspaceId: workspaceA, layer: 'local' })
      expect(binder.describe('selected').getSnapshot().view).toBeUndefined()
      expect(binder.selection().getSnapshot().error).toBe('The Host returned settings for a different workspace.')
    },
  )

  it('keeps global consumers global while selected forms cache workspace layers independently', async () => {
    const { binder, describeCall } = bench()
    const spec = { namespace: 'agent-presets', decode: (value: unknown) => value as { default: string } }
    const global = binder.bind(spec)
    const selected = binder.bind(spec, 'selected')
    await binder.describe().ensure()
    await binder.selectTarget({ workspaceId: workspaceA })
    expect(selected.getSnapshot().value?.default).toBe(workspaceA)
    expect(global.getSnapshot().value?.default).toBe('global')
    await binder.selectTarget({ workspaceId: workspaceB, layer: 'shared' })
    expect(selected.getSnapshot().value?.default).toBe(workspaceB)
    await binder.selectTarget({ workspaceId: workspaceA })
    expect(describeCall).toHaveBeenCalledTimes(3)
    expect(binder.selection().getSnapshot().target).toEqual({ workspaceId: workspaceA, layer: 'local' })
  })

  it('settles a workspace write into its original mirror after another workspace is selected', async () => {
    const { binder, mutate } = bench()
    const selected = binder.bind({ namespace: 'agent-presets', decode: (value: unknown) => value as { default: string } }, 'selected')
    await binder.selectTarget({ workspaceId: workspaceA })
    const pending = Promise.withResolvers<RpcResponse<SettingsNamespaceView>>()
    mutate.mockReturnValueOnce(pending.promise)
    const writing = selected.set('default', 'preset-a')
    await vi.waitFor(() => { expect(mutate).toHaveBeenCalledOnce() })
    await binder.selectTarget({ workspaceId: workspaceB })
    await selected.set('default', 'preset-b')
    pending.resolve(response(row({ workspaceId: workspaceA, layer: 'local' }, 'preset-a', 1)))
    await writing
    expect(selected.getSnapshot().value?.default).toBe('preset-b')
    await binder.selectTarget({ workspaceId: workspaceA })
    expect(selected.getSnapshot().value?.default).toBe('preset-a')
    expect(mutate.mock.calls[0]?.[0]).toMatchObject({ workspaceId: workspaceA, layer: 'local', expectedRevision: 0 })
    expect(mutate.mock.calls[1]?.[0]).toMatchObject({ workspaceId: workspaceB, layer: 'local', expectedRevision: 0 })
  })

  it('reports an unknown workspace without displaying the global document', async () => {
    const { binder, describeCall } = bench()
    await binder.describe().ensure()
    describeCall.mockRejectedValueOnce(new Error('workspace not found'))
    await binder.selectTarget({ workspaceId: workspaceA })
    expect(binder.describe('selected').getSnapshot().view).toBeUndefined()
    expect(binder.selection().getSnapshot().error).toBe('workspace not found')
    expect(binder.selection().getSnapshot().target.workspaceId).toBe(workspaceA)
  })

  it('refreshes only the changed workspace and rejects a differently addressed write answer', async () => {
    const { binder, describeCall } = bench()
    await binder.selectTarget({ workspaceId: workspaceA })
    await binder.selectTarget({ workspaceId: workspaceB })
    const before = binder.describe('selected').getSnapshot()
    binder.describe({ workspaceId: workspaceB, layer: 'local' }).acceptView(row({ workspaceId: workspaceA, layer: 'local' }, 'wrong', 9))
    expect(binder.describe('selected').getSnapshot()).toBe(before)
    binder.refresh(workspaceA)
    await vi.waitFor(() => { expect(describeCall).toHaveBeenCalledTimes(3) })
    expect(describeCall.mock.calls.at(-1)?.[0].workspaceId).toBe(workspaceA)
  })

  it('shows trust-write failure while retaining the selected workspace', async () => {
    const { binder, trust } = bench()
    await binder.selectTarget({ workspaceId: workspaceA })
    trust.mockRejectedValueOnce(new Error('Host write failed'))
    await binder.setWorkspaceTrust(true)
    expect(trust).toHaveBeenCalledWith({ workspaceId: workspaceA, trusted: true })
    expect(binder.selection().getSnapshot()).toMatchObject({ target: { workspaceId: workspaceA }, loading: false, error: 'Host write failed' })
  })
})
