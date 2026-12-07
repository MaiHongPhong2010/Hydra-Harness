/**
 * Package-owned invariant companion for `@hydraharness/harness-hooks-registry`.
 * @module @hydraharness/harness-hooks-registry/invariant
 */

import type { Context } from '@hydraharness/cordis'
import type { InvariantFailure, InvariantInstaller } from '@hydraharness/harness-invariants'
import type { HookRecordSnapshot } from './types.ts'

const PACKAGE_NAME = '@hydraharness/harness-hooks-registry'

/** Cordis companion plugin name. */
export const name = 'hooks-registry-invariant'
/** Service required before the companion can reserve package ownership. */
export const inject = ['invariants']

/**
 * Mounted bridges follow stored records and the common optional-plugin policy
 * after reconciliation. An admitted record is live, and an inactive one is
 * stopped. The reconciliation event carries the authoritative projection.
 */
const install: InvariantInstaller = (ctx: Context, fail: InvariantFailure) => {
  ctx.on('hooks-registry/reconciled', (snapshot: HookRecordSnapshot) => {
    for (const record of snapshot.records) {
      const enabled = record.enabled && ctx.get('optionalPlugins')?.enabled !== false
      if (enabled && record.status === 'stopped') {
        fail(`enabled hook record ${JSON.stringify(record.name)} has no live bridge after reconciliation`)
      }
      if (!enabled && record.status !== 'stopped') {
        fail(`inactive hook record ${JSON.stringify(record.name)} still reports ${record.status}`)
      }
    }
  })
}

/**
 * Register this package's invariant companion.
 * @param ctx - Cordis context carrying the invariant service.
 * @returns the installed registration's disposer after setup succeeds.
 */
export const apply = (ctx: Context): Promise<() => void> =>
  Promise.resolve(ctx.invariants.register(PACKAGE_NAME, install))
