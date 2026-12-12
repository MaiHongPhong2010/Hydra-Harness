/**
 * Cross-domain sessions face: the contract surface sibling domains (today:
 * workspaces) consume instead of the sessions implementation. The sessions
 * domain satisfies it structurally — SessionRuntime is assignable, checked
 * wherever the assembly layer or a test injects the real service — so
 * widening this face is the explicit act of widening the inter-domain
 * dependency.
 */

import type { SessionId, WorkspaceId } from '@hydraharness/harness-api-remotes/client'
import type { ObservableSnapshot } from './store.ts'

/** Session-list row facts sibling domains read: recency, blank-reuse eligibility, and its cwd canon. */
export interface SessionsPortSummary {
  id: SessionId
  /** Empty-log bit (blank sessions are reused by New Session instead of minting another). */
  blank: boolean
  cwd?: string
  updatedAt: number
  running: boolean
  parentId?: SessionId
  origin?: 'subagent'
}

/** Session-list facts sibling domains read: readiness, selection, and the row map. */
export interface SessionsPortList {
  ids: SessionId[]
  byId: Record<SessionId, SessionsPortSummary>
  current: SessionId | undefined
  phase: 'pending' | 'ready'
}

/** The sessions-service face injected into sibling domains. */
export interface SessionsPort {
  /** Observable list snapshot (read face only; writes stay inside the sessions domain). */
  readonly list: ObservableSnapshot<SessionsPortList>
  /**
   * Create or explicitly adopt a session on the host.
   * @param opts - target workspace and optional confirmed blank-reuse id.
   * @returns the created or adopted session id.
   */
  create(opts: {
    workspaceId?: WorkspaceId
    /** Allocate a task directory for a new chat outside projects. */
    projectless?: true
    sessionId?: SessionId
    reuseWorkspaceBlank?: true
    /**
     * Local list-row cwd fill for the create echo. The Host derives cwd from
     * the Workspace and this value is not sent on the wire; New Session
     * supplies the Workspace path so the hero composer can resolve ownership
     * before `host/session-added` arrives.
     */
    cwd?: string
  }): Promise<SessionId>
  /**
   * Select a session as current.
   * @param id - session id (must exist in the list store).
   */
  open(id: SessionId): void
  /**
   * Publish a Host-confirmed composition selection.
   * @param sessionId - switched session.
   * @param agentPreset - confirmed preset id.
   */
  noteAgentPreset(sessionId: SessionId, agentPreset: string): void
  /** Clear the current selection into the no-session view state. */
  clear(): void
}
