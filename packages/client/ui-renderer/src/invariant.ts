/**
 * Package-owned invariant companion for `@hydraharness/harness-client-ui-renderer`.
 * @module @hydraharness/harness-client-ui-renderer/invariant
 */

/* jscpd:ignore-start */
import type { Context } from '@hydraharness/cordis'
import type { InvariantInstaller } from '@hydraharness/harness-invariants'

const PACKAGE_NAME = '@hydraharness/harness-client-ui-renderer'

/** Cordis companion plugin name. */
export const name = 'client-ui-renderer-invariant'
/** Service required before the companion can reserve package ownership. */
export const inject = ['invariants']

/**
 * No runtime invariant: resource subscriptions expose their snapshots directly.
 * The registry keeps provider and holder ownership private and emits no separate
 * events that could disagree with those snapshots.
 */
const install: InvariantInstaller = () => {}

/**
 * Register this package's invariant companion.
 * @param ctx - Cordis context carrying the invariant service.
 * @returns the installed registration's disposer after setup succeeds.
 */
export const apply = (ctx: Context): Promise<() => void> =>
  Promise.resolve(ctx.invariants.register(PACKAGE_NAME, install))
/* jscpd:ignore-end */
