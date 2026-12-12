/** Invariant ownership for the native Schedule browser adapter. */
import type { Context } from '@hydraharness/cordis'
import type { InvariantInstaller } from '@hydraharness/harness-invariants'

/** Companion plugin name. */
export const name = 'client-ui-schedule-invariant'
/** Required invariant registry. */
export const inject = ['invariants']

// No runtime invariant: the adapter has no authoritative mutation stream of its own.
const install: InvariantInstaller = () => {}

/**
 * Reserve package invariant ownership.
 * @param ctx - invariant registry context.
 * @returns the registration disposer.
 */
export const apply = (ctx: Context): Promise<() => void> =>
  Promise.resolve(ctx.invariants.register('@hydraharness/harness-client-ui-schedule', install))
