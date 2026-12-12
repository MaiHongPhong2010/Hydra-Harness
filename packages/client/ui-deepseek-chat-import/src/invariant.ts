/** Invariant ownership for the DeepSeek import browser adapter. */
import type { Context } from '@hydraharness/cordis'
import type { InvariantInstaller } from '@hydraharness/harness-invariants'

/** Companion plugin name. */
export const name = 'client-ui-deepseek-chat-import-invariant'
/** Required invariant registry. */
export const inject = ['invariants']

// No runtime invariant: import records and workspace membership are owned by the Host.
const install: InvariantInstaller = () => {}

/**
 * Reserve package invariant ownership.
 * @param ctx - invariant registry context.
 * @returns the registration disposer.
 */
export const apply = (ctx: Context): Promise<() => void> =>
  Promise.resolve(ctx.invariants.register('@hydraharness/harness-client-ui-deepseek-chat-import', install))
