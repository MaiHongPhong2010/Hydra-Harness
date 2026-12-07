/** Notification policy registration uses the real settings validator and lifecycle. */
import { Context } from '@hydraharness/cordis'
import SettingsProvider, { settingsNamespace } from '@hydraharness/harness-settings'
import { afterEach, expect, it } from 'vitest'
import * as Notifications from '../src/index.ts'

class MemorySettings extends SettingsProvider {
  readonly writable = true
  protected load() { return Promise.resolve({}) }
  protected persist() { return Promise.resolve() }
}

const contexts: Context[] = []
afterEach(async () => { for (const ctx of contexts.splice(0)) await ctx.fiber.dispose() })

it('registers defaults and retains accepted choices across plugin replacement', async () => {
  const ctx = new Context()
  contexts.push(ctx)
  await ctx.plugin(MemorySettings)
  const fiber = await ctx.plugin(Notifications)
  const ns = settingsNamespace('notifications')
  const descriptor = () => ctx.settings.describe().find(entry => entry.ns === ns)
  expect(descriptor()?.value).toEqual({ completion: 'background', permissionPrompts: true, questions: true, sound: 'default' })
  const choices = { completion: 'always', permissionPrompts: false, questions: false, sound: 'off' }
  await ctx.settings.update(ns, choices)
  expect(descriptor()?.value).toEqual(choices)
  await fiber.dispose()
  expect(descriptor()).toBeUndefined()
  await ctx.plugin(Notifications)
  expect(descriptor()?.value).toEqual(choices)
  await ctx.settings.update(ns, { completion: 'never' })
  expect(descriptor()?.value).toEqual({ ...choices, completion: 'never' })
})

it('rejects invalid policy writes without replacing the last accepted value', async () => {
  const ctx = new Context()
  contexts.push(ctx)
  await ctx.plugin(MemorySettings)
  await ctx.plugin(Notifications)
  const ns = settingsNamespace('notifications')
  const before = ctx.settings.describe().find(entry => entry.ns === ns)?.value
  for (const patch of [{ completion: 'sometimes' }, { permissionPrompts: 'yes' }, { questions: 'yes' }, { sound: 'loud' }]) {
    await expect(ctx.settings.update(ns, patch)).rejects.toThrow()
    expect(ctx.settings.describe().find(entry => entry.ns === ns)?.value).toEqual(before)
  }
})
