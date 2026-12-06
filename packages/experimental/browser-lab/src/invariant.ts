/** Package ownership for Browser lab checks. */

import type { Context } from '@hydraharness/cordis'
import type { InvariantInstaller } from '@hydraharness/harness-invariants'

/** Cordis invariant companion name. */
export const name = 'browser-lab-invariant'
/** Registry required by this companion. */
export const inject = ['invariants']

/** No runtime invariant: the worker's private tab lease and projected evidence are checked at command admission. */
const install: InvariantInstaller = () => {}

/** Register this package's invariant installer.
 * @param ctx - Cordis context with the invariant registry.
 * @returns the registry disposer.
 */
export function apply(ctx: Context): Promise<() => void> {
  return Promise.resolve(ctx.invariants.register('@hydraharness/harness-experimental-browser-lab', install))
}
