/** Package-owned invariant companion for browser device descriptions. */
import type { Context } from '@hydraharness/cordis'
import type { InvariantInstaller } from '@hydraharness/harness-invariants'

/** Cordis companion plugin name. */
export const name = 'client-ui-device-info-invariant'
/** Service required to register package ownership. */
export const inject = ['invariants']

/** No runtime invariant: each synchronous read derives its result from the browser and retains no mutable state. */
const install: InvariantInstaller = () => {}

/**
 * Reserve ownership for this package's invariant companion.
 * @param ctx - context carrying the invariant registry.
 * @returns disposer of the package registration.
 */
export const apply = (ctx: Context): Promise<() => void> =>
  Promise.resolve(ctx.invariants.register('@hydraharness/harness-client-ui-device-info', install))
