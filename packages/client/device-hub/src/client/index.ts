/** Browser presence consumer over the native Host's authenticated admission routes. */
import type { Context } from '@hydraharness/cordis'
import type {} from '@hydraharness/harness-client-ui-device-info/client'
import type { DeviceHubService } from '../types.ts'
import { BrowserHub } from '../runtime.ts'

declare module '@hydraharness/cordis' {
  interface Context {
    /** Device directory for the admitted browser connection. */
    deviceHub: DeviceHubService
  }
}

/** Browser information required for reporting after authenticated presence opens. */
export const inject = ['deviceInfo']

/**
 * Mount one browser connection and directory service for this plugin's lifetime.
 * @param ctx - browser context carrying the device description service.
 */
export function apply(ctx: Context): void {
  const runtime = new BrowserHub(() => ctx.deviceInfo.getClientInfo())
  ctx.provide('deviceHub', runtime)
  ctx.effect(() => {
    runtime.start()
    return () => runtime.dispose()
  })
}
