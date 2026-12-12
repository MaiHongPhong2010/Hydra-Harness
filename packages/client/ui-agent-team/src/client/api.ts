/** Native Team capability and request-history metadata; task values stay in Session projections. */
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { SessionId, SnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { ClientConnectionRpc } from '@hydraharness/harness-client-connection/client'

/** Host capability and request-history facts used to gate Team controls. */
export interface TeamCapability {
  readonly available: boolean | null
  readonly hasUsedModel: boolean | null
}

/** Native Team operation used by the browser adapter. */
export type TeamRequest = (method: 'get' | 'setEnabled', payload: Record<string, unknown>) => Promise<unknown>

/** Metadata-only controller shared by the root's menu entries. */
export interface TeamController {
  readonly source: SnapshotStore<TeamCapability>
  /** Read current capability and request history, returning null when unsupported. */
  probe: () => Promise<boolean | null>
  /** Save root mode through the shared carrier; the Session projection owns its visible result. */
  select: (enabled: boolean) => Promise<void>
  /** Ignore responses belonging to a disposed root view. */
  dispose: () => void
}

/**
 * Bind Team operations to the application's shared RPC carrier.
 * @param rpc - carrier owning routing, request identities and envelope validation.
 * @returns a Team operation returning the acknowledged Host value.
 */
export function createRequest(rpc: ClientConnectionRpc): TeamRequest {
  return async (method, payload) => {
    const result = await rpc.call('/api', `agentTeams.${method}`, payload)
    if (!result.ok) throw new Error(result.error.message)
    return result.value
  }
}

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function metadata(value: unknown): boolean {
  if (!record(value) || typeof value.enabled !== 'boolean' || !Array.isArray(value.tasks)
    || typeof value.hasUsedModel !== 'boolean') throw new Error('Invalid Team capability response.')
  return value.hasUsedModel
}

/**
 * Own only capability and request-use metadata for one root; never mirror its mode or task board.
 * @param sessionId - root Session addressed by both operations.
 * @param send - native HTTP adapter or deterministic test transport.
 * @returns metadata observation, probing, saving and disposal.
 */
export function createController(sessionId: SessionId, send: TeamRequest): TeamController {
  const source = createSnapshotStore<TeamCapability>({ available: null, hasUsedModel: null })
  let generation = 0
  let disposed = false
  return {
    source,
    async probe(): Promise<boolean | null> {
      const current = ++generation
      source.set({ ...source.getSnapshot(), hasUsedModel: null })
      try {
        const used = metadata(await send('get', { sessionId }))
        if (!disposed && current === generation) source.set({ available: true, hasUsedModel: used })
        return used
      } catch (_error: unknown) {
        // Unsupported or unavailable Hosts omit the feature instead of advertising a broken switch.
        if (!disposed && current === generation) source.set({ available: false, hasUsedModel: null })
        return null
      }
    },
    async select(enabled: boolean): Promise<void> {
      const current = ++generation
      const used = metadata(await send('setEnabled', { sessionId, enabled }))
      if (!disposed && current === generation) source.set({ available: true, hasUsedModel: used })
    },
    dispose() { disposed = true; generation++ },
  }
}
