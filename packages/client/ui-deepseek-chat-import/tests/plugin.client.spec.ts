// @vitest-environment jsdom
import { Context } from '@hydraharness/cordis'
import { SlotRegistry } from '@hydraharness/harness-client-runtime/client'
import { LocaleRuntime } from '@hydraharness/harness-client-locale/client'
import { describe, expect, it, vi } from 'vitest'
import { apply, inject } from '../src/client/index.ts'
import * as hostPlugin from '../src/index.ts'
import type { ImportInjected } from '../src/client/ImportRow.tsx'

describe('DeepSeek import contribution lifetime', () => {
  it('loads the Host projection and binds workspace actions to the registered client scope', async () => {
    const ctx = new Context()
    await ctx.plugin(hostPlugin).await()
    await ctx.plugin(SlotRegistry).await()
    ctx.provide('locale', new LocaleRuntime(ctx))
    ctx.provide('connection', { isLoopback: true } as never)
    const refresh = vi.fn(async () => {})
    const pickDirectory = vi.fn(async (): Promise<string | null> => null)
    const create = vi.fn(async ({ path }: { path: string }) => ({ path }))
    ctx.provide('sessions', { refresh } as never)
    ctx.provide('workspaces', { pickDirectory, create } as never)
    const slots = ctx.get('slots') as SlotRegistry
    slots.register({ name: 'root', children: { 'settings.general.data.item': { kind: 'list', scope: 'root' } } } as never, () => null)
    const fiber = ctx.plugin({ inject, apply })
    await fiber.await()
    const entry = slots.entries('settings.general.data.item')[0]!
    expect((entry.options.label as () => string)()).toBe('Import DeepSeek chats')
    const face = entry.inject?.() as unknown as ImportInjected
    expect(face.limits).toBeTypeOf('function')
    expect(face.upload).toBeTypeOf('function')
    expect(face.account).toBeTypeOf('function')
    await face.refreshSessions()
    expect(refresh).toHaveBeenCalledOnce()
    expect(await face.addWorkspace()).toBeNull()
    pickDirectory.mockResolvedValueOnce('/chosen')
    expect(await face.addWorkspace()).toEqual({ path: '/chosen' })
    expect(create).toHaveBeenCalledWith({ path: '/chosen' })
    await ctx.fiber.dispose()
  })
  it('registers once after the settings group appears and withdraws on unload', async () => {
    const ctx = new Context()
    await ctx.plugin(SlotRegistry).await()
    ctx.provide('locale', new LocaleRuntime(ctx))
    ctx.provide('connection', { isLoopback: true } as never)
    ctx.provide('sessions', { refresh: vi.fn(async () => {}) } as never)
    ctx.provide('workspaces', { pickDirectory: vi.fn(), create: vi.fn() } as never)
    const plugin = ctx.plugin({ inject, apply })
    await plugin.await()
    const slots = ctx.get('slots') as SlotRegistry
    expect(slots.entries('settings.general.data.item')).toHaveLength(0)
    const removeGroup = slots.register({
      name: 'root', children: { 'settings.general.data.item': { kind: 'list', scope: 'root' } },
    } as never, () => null)
    expect(slots.entries('settings.general.data.item')).toHaveLength(1)
    await plugin.dispose()
    expect(slots.entries('settings.general.data.item')).toHaveLength(0)
    removeGroup()
    await ctx.fiber.dispose()
  })

  it('keeps the local import action absent for a remote browser connection', async () => {
    const ctx = new Context()
    await ctx.plugin(SlotRegistry).await()
    ctx.provide('locale', new LocaleRuntime(ctx))
    ctx.provide('connection', { isLoopback: false } as never)
    ctx.provide('sessions', {} as never)
    ctx.provide('workspaces', {} as never)
    const slots = ctx.get('slots') as SlotRegistry
    slots.register({
      name: 'root', children: { 'settings.general.data.item': { kind: 'list', scope: 'root' } },
    } as never, () => null)
    await ctx.plugin({ inject, apply }).await()
    expect(slots.entries('settings.general.data.item')).toHaveLength(0)
    await ctx.fiber.dispose()
  })
})
