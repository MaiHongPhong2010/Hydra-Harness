// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest'
import { stubSettingsScope } from '@hydraharness/harness-client-test-runtime'
import type { DesktopPreferences } from '../src/preferences.ts'
import type { NativePreferencesApi } from '../src/client/desktop-preferences.ts'
import { DesktopPreferencesController } from '../src/client/DesktopPreferencesController.ts'

const defaults: DesktopPreferences = { terminalShell: '', closeConfirmation: 'never', popoutHotkey: '', popoutStandalone: false,
  fileOpenDestination: 'editor', fullView: false, bottomPanelControl: true, terminalLocation: 'bottom' }

describe('native preference acceptance', () => {
  it.each(['rejection', 'unacknowledged'] as const)('restores the previous native value after %s persistence', async (mode) => {
    const settings = stubSettingsScope<DesktopPreferences>()
    settings.publish({ value: defaults, writable: true, status: 'ready' })
    if (mode === 'rejection') settings.set.mockRejectedValueOnce(new Error('fixture write failure'))
    const configure = vi.fn(async () => defaults)
    const controller = new DesktopPreferencesController(settings.scope, { configure } as unknown as NativePreferencesApi)
    await expect(controller.save('popoutHotkey', 'Control+Alt+H')).rejects.toThrow()
    expect(configure.mock.calls).toEqual([[{ popoutHotkey: 'Control+Alt+H' }], [{ popoutHotkey: '' }]])
    expect(settings.scope.getSnapshot().value?.popoutHotkey).toBe('')
  })

  it('never writes a hotkey that the native owner rejected', async () => {
    const settings = stubSettingsScope<DesktopPreferences>()
    settings.publish({ value: defaults, writable: true, status: 'ready' })
    const controller = new DesktopPreferencesController(settings.scope, { configure: async () => { throw new Error('Hotkey conflict') } } as unknown as NativePreferencesApi)
    await expect(controller.save('popoutHotkey', 'Control+Alt+H')).rejects.toThrow('Hotkey conflict')
    expect(settings.set).not.toHaveBeenCalled()
  })

  it('applies only the native fields advertised by the window owner', async () => {
    const settings = stubSettingsScope<DesktopPreferences>()
    settings.publish({ value: { ...defaults, popoutHotkey: 'Control+Alt+H' }, writable: true, status: 'ready' })
    settings.set.mockImplementation((field: string, value: unknown) => {
      settings.publish({ value: { ...defaults, popoutHotkey: 'Control+Alt+H', [field]: value }, writable: true, status: 'ready' })
    })
    const configure = vi.fn(async () => ({ terminalShell: '' }))
    const controller = new DesktopPreferencesController(settings.scope, {
      fields: ['terminalShell'], configure, status: async () => ({
        shells: [], startup: { available: false, enabled: false }, notifications: false, preferences: {},
      }),
    })
    const stop = controller.start()
    try {
      await controller.save('fullView', true)
      expect(configure.mock.calls).toEqual([[{ terminalShell: '' }]])
      expect(settings.scope.getSnapshot().value?.fullView).toBe(true)
    } finally { stop() }
  })

  it('lets a secondary window save without replaying its Host snapshot', async () => {
    const settings = stubSettingsScope<DesktopPreferences>()
    settings.publish({ value: defaults, writable: true, status: 'ready' })
    settings.set.mockImplementation((field: string, value: unknown) => {
      settings.publish({ value: { ...defaults, [field]: value }, writable: true, status: 'ready' })
    })
    const configure = vi.fn(async () => ({ popoutStandalone: true }))
    const controller = new DesktopPreferencesController(settings.scope, {
      applySavedPreferences: false,
      fields: ['popoutStandalone'],
      configure,
      status: async () => ({ shells: [], startup: { available: false, enabled: false }, notifications: false, preferences: {} }),
    })
    const stop = controller.start()
    try {
      await controller.save('popoutStandalone', true)
      expect(configure.mock.calls).toEqual([[{ popoutStandalone: true }]])
      expect(settings.scope.getSnapshot().value?.popoutStandalone).toBe(true)
    } finally { stop() }
  })

  it('restores another window\'s accepted value after a revision conflict', async () => {
    const settings = stubSettingsScope<DesktopPreferences>()
    settings.publish({ value: defaults, writable: true, status: 'ready' })
    settings.set.mockImplementation(() => {
      settings.publish({ value: { ...defaults, popoutHotkey: 'Control+Alt+J' }, revision: 2 })
      throw new Error('Revision conflict')
    })
    const configure = vi.fn(async () => defaults)
    const controller = new DesktopPreferencesController(settings.scope, { configure } as unknown as NativePreferencesApi)
    await expect(controller.save('popoutHotkey', 'Control+Alt+H')).rejects.toThrow('Revision conflict')
    expect(configure.mock.calls).toEqual([[{ popoutHotkey: 'Control+Alt+H' }], [{ popoutHotkey: 'Control+Alt+J' }]])
  })
})
