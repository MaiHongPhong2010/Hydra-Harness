/** Package-owned state checks for Browser runtime. */
import type { Context } from '@hydraharness/cordis'
import type { InvariantInstaller } from '@hydraharness/harness-invariants'

/** Companion plugin name. */
export const name = 'browser-runtime-invariant'
/** Registry used to reserve one package contribution. */
export const inject = ['invariants']

/** No runtime invariant: Browser connections are keyed by live agents and inspected through owner-scoped operations. */
const install: InvariantInstaller = () => {}

/**
 * @param ctx - scope that owns the registration.
 * @returns its disposer.
 */
export const apply = (ctx: Context): Promise<() => void> =>
  Promise.resolve(ctx.invariants.register('@hydraharness/harness-browser-runtime', install))
