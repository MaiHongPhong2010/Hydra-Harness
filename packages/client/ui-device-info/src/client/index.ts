/** Browser information service available independently of the Host connection. */
import type { Context } from '@hydraharness/cordis'
import type { DeviceInfoService } from '../types.ts'
import { getClientInfo } from '../browser.ts'

declare module '@hydraharness/cordis' {
  interface Context {
    /** On-demand descriptions of the browser's current device. */
    deviceInfo: DeviceInfoService
  }
}

/**
 * Provide browser information for the plugin's lifetime.
 * @param ctx - browser Cordis context receiving the service.
 */
export function apply(ctx: Context): void {
  ctx.provide('deviceInfo', { getClientInfo } satisfies DeviceInfoService)
}
