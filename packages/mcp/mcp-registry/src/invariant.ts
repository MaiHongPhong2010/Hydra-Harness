/**
 * Package-owned invariant companion for `@hydraharness/harness-mcp-registry`.
 * @module @hydraharness/harness-mcp-registry/invariant
 */

import type { Context } from '@hydraharness/cordis'
import type { InvariantFailure, InvariantInstaller } from '@hydraharness/harness-invariants'
import type { McpServerSnapshot } from './types.ts'

const PACKAGE_NAME = '@hydraharness/harness-mcp-registry'

/** Cordis companion plugin name. */
export const name = 'mcp-registry-invariant'
/** Service required before the companion can reserve package ownership. */
export const inject = ['invariants']

/**
 * Mounted servers follow stored records and the common optional-plugin policy
 * after reconciliation. An admitted record is live, and an inactive one is
 * stopped. The reconciliation event carries the authoritative projection.
 */
const install: InvariantInstaller = (ctx: Context, fail: InvariantFailure) => {
  ctx.on('mcp-servers/reconciled', (snapshot: McpServerSnapshot) => {
    for (const server of snapshot.servers) {
      const enabled = server.enabled && ctx.get('optionalPlugins')?.enabled !== false
      if (enabled && server.status === 'stopped') {
        fail(`enabled MCP server ${JSON.stringify(server.name)} has no live mount after reconciliation`)
      }
      if (!enabled && server.status !== 'stopped') {
        fail(`inactive MCP server ${JSON.stringify(server.name)} still reports ${server.status}`)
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
