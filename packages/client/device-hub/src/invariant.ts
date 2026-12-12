/** Invariant ownership for browser device presence. */
import type { Context } from '@hydraharness/cordis'
import type { InvariantInstaller } from '@hydraharness/harness-invariants'

/** Cordis companion plugin name. */
export const name = 'client-device-hub-invariant'
/** Service required to register this companion. */
export const inject = ['invariants']

/** No runtime invariant: the browser owns transport cancellation while the Host owns directory state and admission. */
const install: InvariantInstaller = () => {}

/**
 * Register invariant ownership for the browser consumer.
 * @param ctx - context carrying the invariant registry.
 * @returns disposer of the package registration.
 */
export const apply = (ctx: Context): Promise<() => void> =>
  Promise.resolve(ctx.invariants.register('@hydraharness/harness-client-device-hub', install))
