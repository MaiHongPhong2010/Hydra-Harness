import { Context } from '@hydraharness/cordis'
import { afterEach, expect, it, vi } from 'vitest'
import * as plugin from '../src/client/index.ts'

afterEach(() => vi.unstubAllGlobals())

it('shares the root service with child scopes and removes it when the plugin unloads', async () => {
  vi.stubGlobal('location', undefined)
  const ctx = new Context()
  ctx.provide('deviceInfo', { getClientInfo: () => ({ source: 'browser', evidence: {}, missing: {} }) })
  const fiber = ctx.plugin(plugin)
  await fiber.await()
  const scoped = ctx.extend({})
  expect(scoped.deviceHub).toBe(ctx.deviceHub)
  expect(ctx.deviceHub.available).toBe(false)
  await fiber.dispose()
  expect(ctx.get('deviceHub')).toBeUndefined()
  await ctx.fiber.dispose()
})
