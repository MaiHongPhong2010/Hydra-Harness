// @vitest-environment jsdom
/** Settings shell registration: slot declaration injection, the ledger projections, and HMR recovery. */
import { Context } from '@hydraharness/cordis'
import { describe, expect, it, vi } from 'vitest'
import { SlotRegistry } from '@hydraharness/harness-client-runtime/client'
import { apply as settingsApply, inject as settingsInject } from '@hydraharness/harness-client-ui-settings/client'
import { apply, inject } from '../src/client/index.ts'
import type { SettingsRootInjected } from '../src/client/shell-contract.ts'
import { SettingsRoot } from '../src/client/SettingsRoot.tsx'
import type { GeneralSectionInjected } from '../src/client/GeneralSection.tsx'

async function bench(isLoopback = false) {
  const ctx = new Context()
  await ctx.plugin(SlotRegistry).await()
  // Copy machinery the shell only reads a revision from; the real locale
  // plugin would drag its own settings-row dependencies into this bench.
  ctx.provide('locale', {
    register: () => () => {},
    bind: () => (key: string) => key,
    getSnapshot: () => ({ active: 'en', locales: [], revision: 0 }),
    subscribe: () => () => {},
  } as never)
  const workspaceStatus = vi.fn().mockResolvedValue({ result: { ok: true, value: {
    workspaceId: 'project', trusted: false, trustDecided: false, hasProjectConfig: true,
  } } })
  const setWorkspaceTrust = vi.fn().mockResolvedValue({ result: { ok: true, value: {} } })
  ctx.provide('connection', {
    api: { settings: { describe: async () => ({ result: { ok: false } }), workspaceStatus, setWorkspaceTrust } },
    isLoopback,
  } as never)
  ctx.provide('remote', { $on: () => () => {} } as never)
  await ctx.plugin({ inject: [...settingsInject], apply: settingsApply }).await()
  return { ctx, slots: ctx.get('slots') as SlotRegistry, workspaceStatus, setWorkspaceTrust }
}

function declare(slots: SlotRegistry): () => void {
  return slots.register(
    { name: 'root', children: { 'sidebar.settings': { kind: 'single', scope: 'root' } } } as never,
    () => null,
  )
}

function injectedOf(slots: SlotRegistry): SettingsRootInjected {
  const entry = slots.entries('sidebar.settings')[0]!
  return (entry.inject as () => SettingsRootInjected)()
}

/** The shell's child declarations (chrome, actions, sections, and onboarding overlays). */
const CHILD_SPECS = {
  'settings.trigger': { kind: 'single', scope: 'root' },
  'settings.header': { kind: 'single', scope: 'root' },
  'settings.action': { kind: 'list', scope: 'root' },
  'settings.close': { kind: 'single', scope: 'root' },
  'settings.section': { kind: 'list', scope: 'root' },
  'settings.onboarding': { kind: 'list', scope: 'root' },
} as const

describe('ui-settings apply', () => {
  it('routes the local settings document selection through its owning service', async () => {
    const b = await bench(true)
    declare(b.slots)
    await b.ctx.plugin({ inject: [...inject], apply }).await()
    const face = injectedOf(b.slots)
    expect(face.scope).toBeDefined()
    await face.scope!.select({})
    expect(b.ctx.settingsScope.selection().getSnapshot().target).toEqual({})
    await b.ctx.fiber.dispose()
  })

  it('advertises Plugins navigation only while the shell and real catalog tab are registered', async () => {
    const b = await bench()
    declare(b.slots)
    const fiber = b.ctx.plugin({ inject: [...inject], apply })
    await fiber.await()
    const navigation = b.ctx.settingsNavigation
    expect(navigation.availability.getSnapshot().plugins).toBe(false)
    const removePlugins = b.slots.register({ name: 'settings.section', id: 'plugins',
      children: { 'settings.plugins.tab': { kind: 'list', scope: 'root' } },
    } as never, () => null)
    const removeAll = b.slots.register({ name: 'settings.plugins.tab', id: 'all' } as never, () => null)
    await vi.waitFor(() => { expect(navigation.availability.getSnapshot().plugins).toBe(true) })
    removeAll()
    await vi.waitFor(() => { expect(navigation.availability.getSnapshot().plugins).toBe(false) })
    removePlugins()
    await fiber.dispose()
    expect(navigation.availability.getSnapshot().plugins).toBe(false)
  })

  it('advertises connector-account navigation only while its section and tab are registered', async () => {
    const b = await bench()
    declare(b.slots)
    const fiber = b.ctx.plugin({ inject: [...inject], apply })
    await fiber.await()
    const navigation = b.ctx.settingsNavigation
    expect(navigation.availability.getSnapshot().connectorAccounts).toBe(false)
    const removePlugins = b.slots.register({ name: 'settings.section', id: 'plugins',
      children: { 'settings.plugins.tab': { kind: 'list', scope: 'root' } },
    } as never, () => null)
    const removeAccounts = b.slots.register({ name: 'settings.plugins.tab', id: 'connector-accounts' } as never, () => null)
    await vi.waitFor(() => { expect(navigation.availability.getSnapshot()).toEqual({ plugins: false, connectorAccounts: true }) })
    expect(await navigation.open({ section: 'plugins', tab: 'connector-accounts', target: {} })).toBe(true)
    expect(navigation.requests.getSnapshot()?.tab).toBe('connector-accounts')
    removeAccounts()
    await vi.waitFor(() => { expect(navigation.availability.getSnapshot().connectorAccounts).toBe(false) })
    expect(await navigation.open({ section: 'plugins', tab: 'connector-accounts', target: {} })).toBe(false)
    removePlugins()
    await fiber.dispose()
    expect(navigation.availability.getSnapshot()).toEqual({ plugins: false, connectorAccounts: false })
    expect(navigation.requests.getSnapshot()).toBeNull()
  })

  it('projects preference labels into a cached, ordered search source shared with General', async () => {
    const b = await bench()
    declare(b.slots)
    await b.ctx.plugin({ inject: [...inject], apply }).await()
    const source = injectedOf(b.slots).hooks.generalItems
    const empty = source.getSnapshot()
    expect(empty).toEqual([])
    expect(source.getSnapshot()).toBe(empty)
    const listener = vi.fn()
    const off = source.subscribe(listener)
    b.slots.register({ name: 'settings.general.permissions.item', id: 'safety', label: 'Safety', order: 10 } as never, () => null)
    b.slots.register({ name: 'settings.general.general.item', id: 'language' } as never, () => null)
    const rows = source.getSnapshot()
    expect(rows).toEqual([
      { slot: 'settings.general.general.item', id: 'language', label: 'general.general ', order: 0 },
      { slot: 'settings.general.permissions.item', id: 'safety', label: 'general.permissions Safety', order: 10 },
    ])
    expect(source.getSnapshot()).toBe(rows)
    await vi.waitFor(() => { expect(listener).toHaveBeenCalled() })
    const section = b.slots.entries('settings.section').find(entry => entry.options.id === 'general')!
    const face = (section.inject as unknown as () => GeneralSectionInjected)()
    expect(face.hooks.generalItems).toBe(source)
    off()
    await b.ctx.fiber.dispose()
  })

  it('routes workspace status and explicit trust decisions to the Host and propagates refusals', async () => {
    const b = await bench()
    declare(b.slots)
    await b.ctx.plugin({ inject: [...inject], apply }).await()
    const face = injectedOf(b.slots)
    const id = 'project' as never
    await expect(face.workspaceStatus(id)).resolves.toMatchObject({ workspaceId: id, hasProjectConfig: true })
    expect(b.workspaceStatus).toHaveBeenCalledExactlyOnceWith({ workspaceId: id })
    await face.trustWorkspace(id, true)
    expect(b.setWorkspaceTrust).toHaveBeenCalledExactlyOnceWith({ workspaceId: id, trusted: true })
    const refusal = { result: { ok: false, error: { message: 'Host refused' } } }
    b.workspaceStatus.mockResolvedValueOnce(refusal)
    b.setWorkspaceTrust.mockResolvedValueOnce(refusal)
    await expect(face.workspaceStatus(id)).rejects.toThrow('Host refused')
    await expect(face.trustWorkspace(id, false)).rejects.toThrow('Host refused')
    await b.ctx.fiber.dispose()
  })

  it('declares only the slot registry (a pure composition face, no locale)', () => {
    expect(inject).toEqual(['slots', 'locale', 'connection', 'settingsScope', 'settingsNavigation'])
  })

  it('registers the shell and declares every child slot, before or after the declaration', async () => {
    const before = await bench()
    declare(before.slots)
    await before.ctx.plugin({ inject: [...inject], apply }).await()
    expect(before.slots.entries('sidebar.settings')[0]!.component).toBe(SettingsRoot)
    for (const name of Object.keys(CHILD_SPECS) as Array<keyof typeof CHILD_SPECS>) {
      expect(before.slots.spec(name)).toEqual(CHILD_SPECS[name])
    }

    const after = await bench()
    await after.ctx.plugin({ inject: [...inject], apply }).await()
    expect(after.slots.entries('sidebar.settings')).toHaveLength(0)
    declare(after.slots)
    await Promise.resolve()
    expect(after.slots.entries('sidebar.settings')[0]!.component).toBe(SettingsRoot)
    // The self-inflicted ledger notifications hit the duplicate guard.
    expect(after.slots.entries('sidebar.settings')).toHaveLength(1)
  })

  it('projects the section ledger into ordered nav rows with option defaults', async () => {
    const b = await bench()
    declare(b.slots)
    await b.ctx.plugin({ inject: [...inject], apply }).await()
    const { sections } = injectedOf(b.slots).hooks
    // This package registers the General section itself; every other section
    // arrives from a feature registrant.
    const GENERAL = { id: 'general', order: 0, label: 'general.nav' }
    expect(sections.getSnapshot()).toEqual([GENERAL])
    b.slots.register({ name: 'settings.section', id: 'z', order: 20, label: 'Z' } as never, () => null)
    // No order and no label: both projection defaults apply.
    b.slots.register({ name: 'settings.section', id: 'a' } as never, () => null)
    const rows = sections.getSnapshot()
    expect(rows).toEqual([
      GENERAL,
      { id: 'a', order: 0, label: '' },
      { id: 'z', order: 20, label: 'Z' },
    ])
    // Snapshot identity is stable until the ledger moves (uSES contract).
    expect(sections.getSnapshot()).toBe(rows)
    const listener = vi.fn()
    const off = sections.subscribe(listener)
    b.slots.register({ name: 'settings.section', id: 'b', order: 1, label: 'B' } as never, () => null)
    await Promise.resolve()
    expect(listener).toHaveBeenCalled()
    expect(sections.getSnapshot()).not.toBe(rows)
    off()
  })

  it('projects onboarding entries into stable coordinator order', async () => {
    const b = await bench()
    declare(b.slots)
    await b.ctx.plugin({ inject: [...inject], apply }).await()
    const { onboardingSteps } = injectedOf(b.slots).hooks
    b.slots.register({ name: 'settings.onboarding', id: 'credential', order: 0 } as never, () => null)
    b.slots.register({ name: 'settings.onboarding', id: 'welcome', order: -100 } as never, () => null)
    b.slots.register({ name: 'settings.onboarding', id: 'default-order' } as never, () => null)
    const steps = onboardingSteps.getSnapshot()
    expect(steps).toEqual([
      { id: 'welcome', order: -100 },
      { id: 'credential', order: 0 },
      { id: 'default-order', order: 0 },
    ])
    expect(onboardingSteps.getSnapshot()).toBe(steps)
    const listener = vi.fn()
    const off = onboardingSteps.subscribe(listener)
    b.slots.register({ name: 'settings.onboarding', id: 'later', order: 10 } as never, () => null)
    await Promise.resolve()
    expect(listener).toHaveBeenCalledOnce()
    off()
  })

  it('re-registers after an HMR collapse re-declares the slot (stale disposer must not block)', async () => {
    const b = await bench()
    const redeclare = declare(b.slots)
    await b.ctx.plugin({ inject: [...inject], apply }).await()
    expect(b.slots.entries('sidebar.settings')).toHaveLength(1)
    // Declarer unload: the cascade removes our entry and every child
    // declaration while our local disposer variable goes stale.
    redeclare()
    expect(b.slots.entries('sidebar.settings')).toHaveLength(0)
    expect(b.slots.spec('settings.trigger')).toBeUndefined()
    declare(b.slots)
    await Promise.resolve()
    expect(b.slots.entries('sidebar.settings')[0]!.component).toBe(SettingsRoot)
    for (const name of Object.keys(CHILD_SPECS) as Array<keyof typeof CHILD_SPECS>) {
      expect(b.slots.spec(name)).toEqual(CHILD_SPECS[name])
    }
  })

  it('unregisters the shell and collapses every child slot on teardown', async () => {
    const b = await bench()
    declare(b.slots)
    const fiber = b.ctx.plugin({ inject: [...inject], apply })
    await fiber.await()
    await fiber.dispose()
    expect(b.slots.entries('sidebar.settings')).toHaveLength(0)
    for (const name of Object.keys(CHILD_SPECS) as Array<keyof typeof CHILD_SPECS>) {
      expect(b.slots.spec(name)).toBeUndefined()
    }
  })
})
