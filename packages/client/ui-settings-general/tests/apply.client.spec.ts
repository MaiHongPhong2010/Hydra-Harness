// @vitest-environment jsdom
/** Ownerless-copy registrations: the five seats, dictionaries, thunked labels, and HMR recovery. */
import { Context } from '@hydraharness/cordis'
import z from '@hydraharness/schemastery'
import { describe, expect, it, vi } from 'vitest'
import type { SettingsNamespaceView } from '@hydraharness/harness-api-remotes/client'
import { resolveSlotLabel } from '@hydraharness/harness-client-ui-slots'
import { SlotRegistry } from '@hydraharness/harness-client-runtime/client'
import { LocaleRuntime } from '@hydraharness/harness-client-locale/client'
import { TestRemote } from '@hydraharness/harness-client-test-runtime'
import { apply as settingsApply, inject as settingsInject } from '@hydraharness/harness-client-ui-settings/client'
import { apply, inject } from '@hydraharness/harness-client-ui-settings-general/client'
import { CloseLabel, HeaderContent, TriggerContent } from '../src/client/chrome.tsx'
import { GeneralSection } from '../src/client/GeneralSection.tsx'
import { SettingsDocumentAction } from '../src/client/SettingsDocumentAction.tsx'
import type { SettingsDocumentActionInjected } from '../src/client/SettingsDocumentAction.tsx'
import type { ActionCardsPreferenceInjected } from '../src/client/ActionCardsPreference.tsx'

/** The seats this plugin fills for a loopback browser (slot name → expected component). */
const SEATS = [
  ['settings.trigger', TriggerContent],
  ['settings.header', HeaderContent],
  ['settings.action', SettingsDocumentAction],
  ['settings.close', CloseLabel],
  ['settings.section', GeneralSection],
] as const

async function bench(isLoopback = true, namespaces: SettingsNamespaceView[] = []) {
  const ctx = new Context()
  await ctx.plugin(SlotRegistry).await()
  const locale = new LocaleRuntime(ctx)
  ctx.provide('locale', locale)
  const settingsDescribe = vi.fn(() => Promise.resolve({
    rpcId: 'settings-general' as never,
    result: {
      ok: true as const,
      value: {
        writable: true,
        hasDocument: true,
        namespaces,
      },
    },
  }))
  const settingsOpenDocument = vi.fn(() => Promise.resolve({
    rpcId: 'settings-open' as never,
    result: { ok: true as const, value: { opened: true as const } },
  }))
  const settingsMutate = vi.fn()
  ctx.provide('connection', {
    api: { settings: { describe: settingsDescribe, openDocument: settingsOpenDocument, mutate: settingsMutate } },
    isLoopback,
  } as never)
  new TestRemote(ctx)
  await ctx.plugin({ inject: [...settingsInject], apply: settingsApply }).await()
  return { ctx, slots: ctx.get('slots') as SlotRegistry, locale, settingsDescribe, settingsOpenDocument, settingsMutate }
}

/** Declare the shell's six child slots the way ui-settings' entry does. */
function declare(slots: SlotRegistry): () => void {
  return slots.register(
    {
      name: 'root',
      children: {
        'settings.trigger': { kind: 'single', scope: 'root' },
        'settings.header': { kind: 'single', scope: 'root' },
        'settings.action': { kind: 'list', scope: 'root' },
        'settings.close': { kind: 'single', scope: 'root' },
        'settings.section': { kind: 'list', scope: 'root' },
        'settings.onboarding': { kind: 'list', scope: 'root' },
      },
    } as never,
    () => null,
  )
}

function generalEntry(slots: SlotRegistry) {
  return slots.entries('settings.section').find(e => e.component === GeneralSection)
}

describe('ui-settings-general apply', () => {
  it('tracks the recommendation namespace and exposes only acknowledged preference writes', async () => {
    const namespace: SettingsNamespaceView = { ns: 'action-cards',
      schema: z.object({ enabled: z.boolean().default(true) }).toJSON(),
      value: { enabled: true }, base: { enabled: true }, user: {}, revision: 0, applies: 'live', secrets: [],
    }
    const b = await bench(true, [namespace])
    declare(b.slots)
    const fiber = b.ctx.plugin({ inject: [...inject], apply })
    await fiber.await()
    const entry = () => b.slots.entries('settings.general.general.item')
      .find(row => row.options.id === 'personalized-recommendations')
    await vi.waitFor(() => { expect(entry()).toBeDefined() })
    expect(resolveSlotLabel(entry()!.options.label)).toBe('Personalized recommendations')
    const face = (entry()!.inject as unknown as () => ActionCardsPreferenceInjected)()
    expect(face.hooks.recommendations.getSnapshot().value).toEqual({ enabled: true })
    b.settingsMutate.mockResolvedValueOnce({ rpcId: 'recommendations-write', result: { ok: true,
      value: { ...namespace, value: { enabled: false }, revision: 1 },
    } })
    await face.save(false)
    expect(b.settingsMutate).toHaveBeenCalledWith({ ns: 'action-cards', expectedRevision: 0,
      ops: [{ op: 'set', path: ['enabled'], value: false }],
    })
    expect(face.hooks.recommendations.getSnapshot().value).toEqual({ enabled: false })
    b.settingsMutate.mockResolvedValueOnce({ rpcId: 'recommendations-refused', result: { ok: true,
      value: { ...namespace, value: { enabled: false }, revision: 2 },
    } })
    await expect(face.save(true)).rejects.toThrow('Could not save recommendation settings.')
    b.settingsDescribe.mockResolvedValueOnce({ rpcId: 'namespace-removed' as never,
      result: { ok: true, value: { writable: true, hasDocument: true, namespaces: [] } },
    })
    b.ctx.emit('connection/reset')
    await vi.waitFor(() => { expect(entry()).toBeUndefined() })
    await fiber.dispose()
    await b.ctx.fiber.dispose()
  })

  it('declares the services it uses', () => {
    expect(inject).toEqual(['slots', 'locale', 'connection', 'settingsScope', 'settingsNavigation'])
  })

  it('fills all five seats for declarations before or after apply', async () => {
    const before = await bench()
    declare(before.slots)
    await before.ctx.plugin({ inject: [...inject], apply }).await()
    for (const [name, component] of SEATS) {
      expect(before.slots.entries(name).some(entry => entry.component === component)).toBe(true)
    }
    const entry = generalEntry(before.slots)!
    expect(entry.options).toMatchObject({ id: 'general', order: 0 })
    // The nav label is a locale-following thunk; owners resolve at read time.
    expect(resolveSlotLabel(entry.options.label)).toBe('General')
    expect(before.slots.spec('settings.general.general.item')).toEqual({ kind: 'list', scope: 'root' })
    expect(before.slots.entries('settings.general.general.item')).toEqual([])
    // The onboarding hole stays declared for feature-owned steps; this plugin
    // no longer seats one.
    expect(before.slots.entries('settings.onboarding')).toEqual([])
    const action = before.slots.entries('settings.action').find(entry => entry.options.id === 'open-document')!
    const actionInjected = (action.inject as unknown as () => SettingsDocumentActionInjected)()
    expect(actionInjected.controller.store.getSnapshot().status).toBe('idle')
    expect(actionInjected.hooks.snapshot).toBe(actionInjected.controller.store)
    // Copy rides the standard locale seat: every seat declares the namespace.
    for (const [name] of SEATS) {
      expect(before.slots.entries(name)[0]!.locale).toBe('settings')
    }
    const after = await bench()
    await after.ctx.plugin({ inject: [...inject], apply }).await()
    for (const [name] of SEATS) expect(after.slots.entries(name)).toHaveLength(0)
    declare(after.slots)
    await Promise.resolve()
    for (const [name, component] of SEATS) {
      expect(after.slots.entries(name).some(entry => entry.component === component)).toBe(true)
      // The self-inflicted ledger notifications hit the duplicate guard.
      expect(after.slots.entries(name)).toHaveLength(1)
    }
    await vi.waitFor(() => {
      expect(after.slots.spec('settings.general.general.item')).toEqual({ kind: 'list', scope: 'root' })
    })
  })

  it('registers the en settings dictionary and frees its seat on teardown', async () => {
    const b = await bench()
    declare(b.slots)
    const fiber = b.ctx.plugin({ inject: [...inject], apply })
    await fiber.await()
    expect(b.locale.bind('settings')('title')).toBe('Settings')
    await b.locale.setLocale('en')
    expect(b.locale.bind('settings')('close')).toBe('Close')
    await fiber.dispose()
    // The (ns, locale) seats are free again — the dictionary disposer ran.
    expect(() => b.locale.register('settings', 'en', {})).not.toThrow()
  })

  it('the nav label thunk resolves without re-registration', async () => {
    const b = await bench()
    declare(b.slots)
    await b.ctx.plugin({ inject: [...inject], apply }).await()
    const versions = SEATS.map(([name]) => b.slots.getVersion(name))
    await b.locale.setLocale('en')
    // No ledger churn: freshness rides the thunk (and the renderer's locale
    // subscription), not re-registration.
    SEATS.forEach(([name], i) => {
      expect(b.slots.getVersion(name)).toBe(versions[i]!)
      expect(b.slots.entries(name)).toHaveLength(1)
    })
    expect(resolveSlotLabel(generalEntry(b.slots)!.options.label)).toBe('General')
  })

  it('reads availability from the shared mirror and follows its reconnect refresh', async () => {
    const b = await bench()
    declare(b.slots)
    await b.ctx.plugin({ inject: [...inject], apply }).await()
    const entry = b.slots.entries('settings.action').find(entry => entry.options.id === 'open-document')!
    const { controller } = (entry.inject as unknown as () => SettingsDocumentActionInjected)()
    // The mirror read once at its own boot; the action's load adds no read.
    await vi.waitFor(() => { expect(b.settingsDescribe).toHaveBeenCalledOnce() })
    await controller.load()
    expect(b.settingsDescribe).toHaveBeenCalledOnce()
    expect(controller.store.getSnapshot().status).toBe('ready')
    b.ctx.emit('connection/reset')
    await vi.waitFor(() => { expect(b.settingsDescribe).toHaveBeenCalledTimes(2) })
  })

  it('withholds the loopback-only document action off-loopback', async () => {
    const b = await bench(false)
    declare(b.slots)
    const fiber = b.ctx.plugin({ inject: [...inject], apply })
    await fiber.await()
    expect(b.slots.entries('settings.action')).toEqual([])
    expect(b.settingsDescribe).not.toHaveBeenCalled()
    await fiber.dispose()
    for (const [name] of SEATS) expect(b.slots.entries(name)).toEqual([])
  })

  it('re-registers after an HMR collapse of the declaring chain (stale disposers must not block)', async () => {
    const b = await bench()
    const redeclare = declare(b.slots)
    await b.ctx.plugin({ inject: [...inject], apply }).await()
    // Declarer unload: the cascade removes every seat entry and the item
    // declaration while our local disposers go stale.
    redeclare()
    for (const [name] of SEATS) expect(b.slots.entries(name)).toHaveLength(0)
    expect(b.slots.spec('settings.general.general.item')).toBeUndefined()
    declare(b.slots)
    await Promise.resolve()
    for (const [name, component] of SEATS) {
      expect(b.slots.entries(name).some(entry => entry.component === component)).toBe(true)
    }
    expect(b.slots.entries('settings.general.general.item')).toEqual([])
    expect(b.slots.spec('settings.general.general.item')).toEqual({ kind: 'list', scope: 'root' })
    // The recovered registrations still ride the locale path.
    await b.locale.setLocale('en')
    expect(resolveSlotLabel(generalEntry(b.slots)!.options.label)).toBe('General')
  })

  it('removes every seat and the item declaration on teardown', async () => {
    const b = await bench()
    declare(b.slots)
    const fiber = b.ctx.plugin({ inject: [...inject], apply })
    await fiber.await()
    expect(b.slots.spec('settings.general.general.item')).toBeDefined()
    await fiber.dispose()
    for (const [name] of SEATS) expect(b.slots.entries(name)).toHaveLength(0)
    expect(b.slots.spec('settings.general.general.item')).toBeUndefined()
  })
})
