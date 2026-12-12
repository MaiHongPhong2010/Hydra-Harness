/** Native catalog metadata read through the application's authenticated RPC carrier. */
import type { ClientConnectionRpc } from '@hydraharness/harness-client-connection/client'
import type { SessionId } from '@hydraharness/harness-client-runtime/client'
import type { ActionCardId } from './types.ts'

/** Eligible native plugin facts; enabled is the persisted selection, not a guessed runtime state. */
export type OfficialPluginInfo = {
  status: 'available'
  title: string
  description: string
  enabled: boolean
  restartRequired: boolean
} | { status: 'refused'; reason: string }

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function catalogText(value: unknown): string | undefined {
  return record(value) && typeof value.en === 'string' ? value.en : undefined
}

function parseInfo(value: unknown): OfficialPluginInfo {
  if (record(value) && value.status === 'refused' && typeof value.reason === 'string') {
    return { status: 'refused', reason: value.reason }
  }
  if (record(value) && value.status === 'available' && typeof value.enabled === 'boolean'
    && (value.restartRequired === undefined || typeof value.restartRequired === 'boolean')) {
    const title = catalogText(value.title)
    const description = catalogText(value.description)
    if (title !== undefined && title.trim() !== '' && description !== undefined) {
      return { status: 'available', title, description, enabled: value.enabled, restartRequired: value.restartRequired === true }
    }
  }
  throw new Error('Invalid native plugin metadata response.')
}

/**
 * Bind the catalog read without exposing a direct settings mutation to the card.
 * @param rpc - shared carrier owning request identity, routing and response envelopes.
 * @returns lookup of an eligible native plugin addressed by its logged proposal.
 */
export function createOfficialPluginLookup(
  rpc: ClientConnectionRpc,
): (sessionId: SessionId, cardId: ActionCardId) => Promise<OfficialPluginInfo> {
  return async (sessionId, cardId) => {
    const result = await rpc.call('/api', 'pluginRecommendations/describe', { args: { sessionId, cardId } })
    return result.ok ? parseInfo(result.value) : { status: 'refused', reason: result.error.code }
  }
}
