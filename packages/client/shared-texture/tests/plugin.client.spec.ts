import { Context } from '@hydraharness/cordis'
import InvariantRegistry from '@hydraharness/harness-invariants'
import { afterEach, describe, expect, it, vi } from 'vitest'
import * as plugin from '../src/client/index.ts'
import * as invariant from '../src/invariant.ts'
import { apply as hostApply } from '../src/index.ts'
import type { SharedTextureClientExport, SharedTextureLease } from '../src/types.ts'

afterEach(() => vi.unstubAllGlobals())

function nativeBridge() {
  let consumer: ((lease: SharedTextureLease) => void) | undefined
  const detached = vi.fn()
  const native: SharedTextureClientExport = {
    onFrame(listener) {
      if (consumer !== undefined) throw new Error('A frame consumer is already registered.')
      consumer = listener
      return () => {
        detached()
        consumer = undefined
      }
    },
  }
  return { native, detached, callback: () => consumer }
}

function lease(): SharedTextureLease {
  return { frame: {} as VideoFrame, metadata: { frame: 1 }, release: vi.fn() }
}

describe('optional native texture client', () => {
  it('provides no service without a shell bridge', async () => {
    vi.stubGlobal('hydraSharedTexture', undefined)
    const ctx = new Context()
    const fiber = ctx.plugin(plugin)
    await fiber.await()
    expect(ctx.get('sharedTexture')).toBeUndefined()
    await ctx.fiber.dispose()
  })

  it('retains native leases while unloading the listener and service before remount', async () => {
    const bridge = nativeBridge()
    vi.stubGlobal('hydraSharedTexture', bridge.native)
    const ctx = new Context()
    const fiber = ctx.plugin(plugin)
    await fiber.await()
    const service = ctx.sharedTexture
    expect(ctx.extend({}).sharedTexture).toBe(service)
    const received = vi.fn()
    const stop = service.onFrame(received)
    const callback = bridge.callback()!
    const borrowed = lease()
    callback(borrowed)
    expect(received).toHaveBeenCalledExactlyOnceWith(borrowed)
    expect(borrowed.release).not.toHaveBeenCalled()
    expect(() => service.onFrame(vi.fn())).toThrow('already registered')
    await fiber.dispose()
    expect(bridge.detached).toHaveBeenCalledOnce()
    expect(ctx.get('sharedTexture')).toBeUndefined()
    expect(borrowed.release).not.toHaveBeenCalled()
    stop()
    expect(bridge.detached).toHaveBeenCalledOnce()
    const late = lease()
    callback(late)
    expect(late.release).toHaveBeenCalledOnce()
    expect(received).toHaveBeenCalledOnce()
    expect(() => service.onFrame(vi.fn())).toThrow('disposed')
    borrowed.release()
    expect(borrowed.release).toHaveBeenCalledOnce()
    const reloaded = ctx.plugin(plugin)
    await reloaded.await()
    const replacement = vi.fn()
    ctx.sharedTexture.onFrame(replacement)
    bridge.callback()!(lease())
    expect(replacement).toHaveBeenCalledOnce()
    await ctx.fiber.dispose()
    expect(bridge.detached).toHaveBeenCalledTimes(2)
  })

  it('contains a failing listener and keeps explicit unsubscribe idempotent', async () => {
    const bridge = nativeBridge()
    vi.stubGlobal('hydraSharedTexture', bridge.native)
    const ctx = new Context()
    await ctx.plugin(plugin).await()
    const warn = vi.spyOn(ctx.logger, 'warn').mockImplementation(() => {})
    const stop = ctx.sharedTexture.onFrame(() => { throw new Error('Consumer failed') })
    const borrowed = lease()
    expect(() => { bridge.callback()!(borrowed) }).not.toThrow()
    expect(borrowed.release).toHaveBeenCalledOnce()
    expect(warn).toHaveBeenCalledOnce()
    stop()
    stop()
    await ctx.fiber.dispose()
    expect(bridge.detached).toHaveBeenCalledOnce()
  })

  it('mounts its Host entry and invariant companion without native state', async () => {
    const ctx = new Context()
    hostApply()
    await ctx.plugin(InvariantRegistry, { enabled: true }).await()
    await expect(ctx.plugin(invariant).await()).resolves.toBeDefined()
    await ctx.fiber.dispose()
  })
})
