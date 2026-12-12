/** Package ownership for the browser's optional native frame bridge. */
import type { Context } from '@hydraharness/cordis'
import type { InvariantInstaller } from '@hydraharness/harness-invariants'

/** Cordis companion plugin name. */
export const name = 'client-shared-texture-invariant'
/** Service required to register package ownership. */
export const inject = ['invariants']

/** No runtime invariant: frame synchronization and settlement belong to the native shell, with no Session events to compare. */
const install: InvariantInstaller = () => {}

/**
 * Reserve ownership of the native frame bridge package.
 * @param ctx - context carrying the invariant registry.
 * @returns disposer of this package's registration.
 */
export const apply = (ctx: Context): Promise<() => void> =>
  Promise.resolve(ctx.invariants.register('@hydraharness/harness-client-shared-texture', install))
