/** Invariant ownership for the native Team browser projection. */
import type { Context } from '@hydraharness/cordis'
import type { InvariantInstaller } from '@hydraharness/harness-invariants'

/** Companion plugin name. */
export const name = 'client-ui-agent-team-invariant'
/** Required invariant registry. */
export const inject = ['invariants']

// No runtime invariant: task and mode mutations belong to the native root Session owner.
const install: InvariantInstaller = () => {}

/**
 * Reserve browser-package invariant ownership.
 * @param ctx - invariant registry context.
 * @returns the registration disposer.
 */
export const apply = (ctx: Context): Promise<() => void> =>
  Promise.resolve(ctx.invariants.register('@hydraharness/harness-client-ui-agent-team', install))
