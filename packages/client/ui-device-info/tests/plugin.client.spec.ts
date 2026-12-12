import { Context } from '@hydraharness/cordis'
import InvariantRegistry from '@hydraharness/harness-invariants'
import { afterEach, describe, expect, it, vi } from 'vitest'
import * as plugin from '../src/client/index.ts'
import * as invariant from '../src/invariant.ts'
import { apply as hostApply } from '../src/index.ts'

afterEach(() => vi.unstubAllGlobals())

describe('browser device service lifecycle', () => {
  it('provides synchronous reads without a connection and removes the service on disposal', async () => {
    vi.stubGlobal('navigator', { userAgent: 'Firefox/138.0' })
    const ctx = new Context()
    const fiber = ctx.plugin(plugin)
    await fiber.await()
    expect(ctx.deviceInfo.getClientInfo().browserName).toBe('Firefox')
    vi.stubGlobal('navigator', { userAgent: 'Chrome/144.0.0.0' })
    expect(ctx.deviceInfo.getClientInfo().browserVersion).toBe('144')
    await fiber.dispose()
    expect(ctx.get('deviceInfo')).toBeUndefined()
    const reloaded = ctx.plugin(plugin)
    await reloaded.await()
    expect(ctx.deviceInfo.getClientInfo().browserName).toBe('Chrome')
    await ctx.fiber.dispose()
  })

  it('mounts its Host entry and invariant companion without browser state', async () => {
    const ctx = new Context()
    hostApply()
    await ctx.plugin(InvariantRegistry, { enabled: true }).await()
    await expect(ctx.plugin(invariant).await()).resolves.toBeDefined()
    await ctx.fiber.dispose()
  })
})
