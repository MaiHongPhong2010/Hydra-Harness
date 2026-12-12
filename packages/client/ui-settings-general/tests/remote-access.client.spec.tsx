// @vitest-environment jsdom
import { Context } from '@hydraharness/cordis'
import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { SlotRegistry } from '@hydraharness/harness-client-runtime/client'
import { LocaleRuntime } from '@hydraharness/harness-client-locale/client'
import { makeTranslate, TestRemote } from '@hydraharness/harness-client-test-runtime'
import { apply as settingsApply, inject as settingsInject } from '@hydraharness/harness-client-ui-settings/client'
import { apply, inject } from '../src/client/index.ts'
import { RemoteAccessLink } from '../src/client/RemoteAccessLink.tsx'
import { en } from '../src/client/locales.ts'
import { resolveSlotLabel } from '@hydraharness/harness-client-ui-slots'

afterEach(() => { cleanup(); vi.unstubAllGlobals() })

describe('Remote access settings entry', () => {
  it.each([
    { protocol: 'https:', boot: { pluginEventsTransport: 'websocket' }, loopback: true, visible: true },
    { protocol: 'http:', boot: { pluginEventsTransport: 'websocket' }, loopback: true, visible: false },
    { protocol: 'https:', boot: {}, loopback: true, visible: false },
    { protocol: 'https:', boot: null, loopback: true, visible: false },
    { protocol: 'https:', boot: undefined, loopback: true, visible: false },
    { protocol: 'https:', boot: { pluginEventsTransport: 'sse' }, loopback: true, visible: false },
    { protocol: 'https:', boot: { pluginEventsTransport: 'websocket' }, loopback: false, visible: true },
  ])('registers for HTTPS Rust Host windows $protocol $boot $loopback', async ({ protocol, boot, loopback, visible }) => {
    vi.stubGlobal('location', new URL(protocol + '//localhost'))
    vi.stubGlobal('__HYDRA_BOOT__', boot)
    const ctx = new Context()
    try {
      await ctx.plugin(SlotRegistry).await()
      ctx.provide('locale', new LocaleRuntime(ctx))
      ctx.provide('connection', {
        isLoopback: loopback,
        api: { settings: { describe: vi.fn(async () => ({
          rpcId: 'remote-access-settings',
          result: { ok: true, value: { writable: false, hasDocument: false, namespaces: [] } },
        })) } },
      } as never)
      new TestRemote(ctx)
      await ctx.plugin({ inject: [...settingsInject], apply: settingsApply }).await()
      const slots = ctx.get('slots') as SlotRegistry
      slots.register({
        name: 'root', children: {
          'settings.trigger': { kind: 'single', scope: 'root' },
          'settings.header': { kind: 'single', scope: 'root' },
          'settings.action': { kind: 'list', scope: 'root' },
          'settings.close': { kind: 'single', scope: 'root' },
          'settings.section': { kind: 'list', scope: 'root' },
          'settings.onboarding': { kind: 'list', scope: 'root' },
        },
      } as never, () => null)
      const fiber = ctx.plugin({ inject: [...inject], apply })
      await fiber.await()
      expect(slots.entries('settings.general.general.item').some(entry => entry.options.id === 'remote-access')).toBe(visible)
      if (visible) expect(resolveSlotLabel(slots.entries('settings.general.general.item')
        .find(entry => entry.options.id === 'remote-access')!.options.label)).toBe('Remote access')
      await fiber.dispose()
      expect(slots.entries('settings.general.general.item').some(entry => entry.options.id === 'remote-access')).toBe(false)
    } finally { await ctx.fiber.dispose() }
  })

  it('opens the same Host management page without replacing the settings tab', () => {
    render(<RemoteAccessLink t={makeTranslate(en)} useSessions={(() => {}) as never}
      useWorkspaces={(() => {}) as never} useResource={(() => {}) as never} />)
    const link = screen.getByRole('link', { name: 'Remote access' })
    expect(link.getAttribute('href')).toBe('/remote-access')
    expect(link.getAttribute('target')).toBe('_blank')
    expect(link.getAttribute('rel')).toBe('noopener noreferrer')
  })
})
