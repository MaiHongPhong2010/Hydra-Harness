/** Optional Client service for the native shell's shared-frame bridge. */
import type { Context } from '@hydraharness/cordis'
import type { SharedTextureClientExport } from '../types.ts'

export type { SharedTextureClientExport, SharedTextureLease } from '../types.ts'

declare module '@hydraharness/cordis' {
  interface Context {
    /** Present only when this document's native shell supplies frame delivery. */
    sharedTexture: SharedTextureClientExport
  }
}

/**
 * Provide plugin-owned frame subscriptions when the native shell exposes them.
 * @param ctx - browser Cordis context receiving the optional service.
 */
export function apply(ctx: Context): void {
  const native = (globalThis as typeof globalThis & {
    hydraSharedTexture?: SharedTextureClientExport
  }).hydraSharedTexture
  if (native === undefined) return
  let active = true
  const subscriptions = new Set<() => void>()
  ctx.effect(() => () => {
    active = false
    for (const stop of subscriptions) stop()
  }, 'shared-texture: native subscriptions')
  ctx.provide('sharedTexture', {
    onFrame(listener) {
      if (!active) throw new Error('Shared texture plugin is disposed.')
      let subscribed = true
      const detach = native.onFrame((lease) => {
        if (!active || !subscribed) {
          lease.release()
          return
        }
        try {
          listener(lease)
        } catch (error) {
          lease.release()
          ctx.logger.warn('Shared texture consumer failed', error)
        }
      })
      const stop = (): void => {
        if (!subscribed) return
        subscribed = false
        subscriptions.delete(stop)
        detach()
      }
      subscriptions.add(stop)
      return stop
    },
  } satisfies SharedTextureClientExport)
}
