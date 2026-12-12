/** Invariant ownership for connector account presentation. */
import type { Context } from '@hydraharness/cordis'
import type { InvariantInstaller } from '@hydraharness/harness-invariants'

/** Companion plugin name. */
export const name = 'client-ui-connector-account-invariant'
/** Required invariant registry. */
export const inject = ['invariants']

// No runtime invariant: registration uniqueness and operation lifetimes belong to the Host.
const install: InvariantInstaller = () => {}

/**
 * Register the package's invariant ownership.
 * @param ctx - invariant registry context.
 * @returns the registration disposer.
 */
export const apply = (ctx: Context): Promise<() => void> =>
  Promise.resolve(ctx.invariants.register('@hydraharness/harness-client-ui-connector-account', install))
