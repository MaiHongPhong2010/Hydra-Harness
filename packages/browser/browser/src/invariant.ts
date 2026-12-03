/** Invariant registration for the provider-independent Browser API. */
import type { Context } from '@hydraharness/cordis'
import type { InvariantInstaller } from '@hydraharness/harness-invariants'

export const name = 'browser-invariant'
export const inject = ['invariants']

/** No runtime invariant: Browser providers own tab and session state. */
const install: InvariantInstaller = () => {}

/**
 * @param ctx - scope receiving the package registration.
 * @returns disposer for that registration.
 */
export const apply = (ctx: Context): Promise<() => void> =>
  Promise.resolve(ctx.invariants.register('@hydraharness/harness-browser', install))
