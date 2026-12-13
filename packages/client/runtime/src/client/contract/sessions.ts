/**
 * The outward sessions-service face — what `ctx.sessions` exposes to feature
 * packages and the renderer host, and therefore exactly what the test
 * runtime's sessions double must implement. Wire-pump entry points
 * (handleMuxEnvelope/handleConnected) and runtime internals stay on the
 * concrete class; cross-domain consumers keep the narrower
 * [SessionsPort](./sessions-port.ts). Widening this interface is the
 * explicit act of widening what features may do to the sessions domain.
 */
import type { Context } from '@hydraharness/cordis'
import type {
  RpcResult, SessionId, SubagentAddress,
} from '@hydraharness/harness-api-remotes/client'
import type { PromptRevisionRequest } from '@hydraharness/harness-host-apiproxy/api'
import type { HostObservable, SessionMaybeProvideInfo, SessionProvideInfo } from '@hydraharness/harness-client-ui-slots'
import type { TypertClientRemote, TypertRemoteScopeApi } from '@hydraharness/harness-typert-protocol'
import type { PendingInteraction } from './pending.ts'
import type { SessionListState, SessionSearchResultItem } from './session-list.ts'
import type { SessionFace } from './session.ts'
import type { ObservableSnapshot } from './store.ts'

/** Client Cordis Context carrying one Agent identity and its scoped Remote namespaces. */
export type AgentContext = Omit<Context, 'remote'> & {
  readonly remote: TypertClientRemote & TypertRemoteScopeApi<'agent'>
}

/** Session assembly handle for SessionProvider/inject factories (identity-stable per session). */
export interface SessionBinding {
  readonly sessionId: SessionId
  /** The outward session face only — feature code never sees the concrete class. */
  readonly session: SessionFace
  readonly ctx: AgentContext
}

/** One plugin's per-session standard-props contribution (see {@link ISessions.provide}). */
export interface SessionProvideContribution {
  /** Bare observable sources, keyed by hook base name ('input' → useInput). */
  hooks?: Record<string, HostObservable<unknown>>
  /** Stable plain members (action callbacks etc.), spread into standard props verbatim. */
  props?: Record<string, unknown>
}

/**
 * Static declaration plus per-session resolver for one standard-kit
 * contribution. The declared names let the renderer construct the same hook
 * and prop surface while no session is current.
 */
export interface SessionProvideDescriptor {
  /** Hook base names (`input` becomes `useInput`). */
  hooks?: readonly string[]
  /** Plain standard-prop names. */
  props?: readonly string[]
  /** Resolve every declared member for one definite session. */
  resolve(binding: SessionBinding): SessionProvideContribution
}

/** An independently held session; releasing it never changes current selection. */
export interface SessionReference {
  readonly sessionId: SessionId
  readonly session: SessionFace
  /** Release this holder exactly once; other holders remain active. */
  release(): void
}

declare module '@hydraharness/harness-client-ui-slots' {
  interface ResourceProtocolMap {
    /** Independently retained session behind an exact conversation resource address. */
    subagentchat: SessionReference
  }
}

declare module '@hydraharness/cordis' {
  interface Events {
    /**
     * Open a conversation resource in the layout-owned secondary chat panel.
     * @mode emit
     * @param address - full conversation resource URL with its exact session scope.
     */
    'subagentchat/open'(address: string): void
  }
}

/** The sessions-service face injected as `ctx.sessions`. */
export interface ISessions {
  /**
   * Open and retain a listed session or an exact catalog child without selecting it.
   * @param address - listed identity or validated direct-parent address.
   * @param options - optional cancellation for this holder only.
   * @returns independently releasable session access.
   * @throws when the address is unavailable or cancellation already occurred.
   */
  retain(address: SessionId | SubagentAddress, options?: { signal?: AbortSignal }): SessionReference
  /**
   * Publish a feature-owned interaction without changing Host wait settlement.
   * @param interaction - carrier with its owning session and stable key.
   * @returns withdrawal of this exact publication.
   */
  publishInteraction(interaction: PendingInteraction): () => void

  /** The useSessions standard feed (list rows + current selection; read face — writes stay inside the domain). */
  readonly list: ObservableSnapshot<SessionListState>
  /** Atomic current-session provide projection (the renderer host's `sessions.provideInfo` feed). */
  readonly currentProvideInfo: HostObservable<SessionMaybeProvideInfo>
  /**
   * Resolve one session's render bundle without selecting it as current.
   * @param id - Session identity to resolve.
   * @returns its render bundle, or undefined when unavailable.
   */
  provideInfo(id: string): SessionProvideInfo | undefined
  /**
   * The `session.search` result bound the wire schema fixes, exposed to
   * presentation as injected data. Not per-connection state: every transport
   * (fixture included) reports the same number.
   */
  readonly searchResultLimit: number
  /**
   * Create or adopt a session without selecting it as current.
   * @param opts - Workspace, directory, or existing identity to adopt.
   * @returns the created or adopted session identity.
   */
  create(opts?: {
    workspaceId?: import('@hydraharness/harness-api-remotes/client').WorkspaceId
    cwd?: string
    sessionId?: SessionId
    reuseWorkspaceBlank?: true
    projectless?: true
  }): Promise<SessionId>
  /**
   * Permanently delete a session after the UI confirmation step.
   * @param sessionId - Session identity to delete.
   */
  delete(sessionId: SessionId): Promise<void>
  /**
   * Select a session as current.
   * @param id - session id (must exist in the list; unknown ids fail loud).
   */
  open(id: SessionId): void
  /**
   * Open a healthy catalog child through its exact direct-parent address.
   * @param address - catalog-derived parent and child ids.
   */
  openSubagent(address: SubagentAddress): void
  /**
   * Resolve an already discovered direct-parent address without opening it.
   * @param id - possible addressed child id.
   * @returns the retained address, when present.
   */
  subagentAddress(id: SessionId): SubagentAddress | undefined
  /**
   * Mark whether a catalog menu is consuming live membership updates.
   * @param parentSessionId - catalog owner.
   * @param open - current menu state.
   */
  setSubagentCatalogOpen(parentSessionId: SessionId, open: boolean): void
  /**
   * Refresh one direct-child catalog.
   * @param parentSessionId - catalog owner.
   * @returns completion of the current or newly started refresh.
   */
  refreshSubagents(parentSessionId: SessionId): Promise<void>
  /**
   * Refresh the session-list baseline, reusing an in-flight pull. A page that
   * aggregates cold list rows (Settings Usage) calls this on mount so those
   * rows carry the Host's latest projection cut instead of the last baseline's.
   * @returns completion of the current or newly started baseline pull.
   */
  refresh(): Promise<void>

  /**
   * Record the composition one session now runs. The agent-preset seat calls
   * this after a successful blank-session switch, so the header label moves
   * with the composition instead of waiting for the next full list refresh.
   * @param sessionId - the switched session.
   * @param agentPreset - the preset id the host confirmed.
   */
  noteAgentPreset(sessionId: SessionId, agentPreset: string): void
  /** Clear the current selection into the no-session view state. */
  clear(): void
  /**
   * Search the Host's visible message-content index. Results stay
   * request-local; the list snapshot remains the metadata authority.
   * @param query - non-blank literal phrase.
   * @param signal - cancellation for a superseded search.
   * @returns bounded results, or a business/transport error.
   */
  search(
    query: string,
    signal: AbortSignal,
  ): Promise<RpcResult<{ items: SessionSearchResultItem[]; hasMore: boolean }>>
  /**
   * Fork a session from a completed-turn prefix of the source; on resolution
   * the child is in the list store and `open()` can target it.
   * @param opts - source session id, the optional event seq anchoring the
   *   cut (the boundary is the first turn/end at or after it; an in-log
   *   anchor in an open turn is unavailable rather than clipped backward),
   *   and whether to increment an inherited durable title before resolving.
   *   `beforeSeq` excludes the selected turn-opening user message's entire turn
   *   and cannot accompany `atSeq`; the first and active turns are supported.
   *   `worktree` requests an independent Git worktree when true, forces the current
   *   workspace when false, and preserves Host defaults when omitted.
   * @returns the child session id.
   * @throws when the fork fails, or when a requested child-title rename fails after creation.
   */
  fork(opts: { sessionId: SessionId; atSeq?: number; beforeSeq?: number; worktree?: boolean; increaseTitle?: boolean }): Promise<SessionId>
  /**
   * Admit a prompt revision or retry and make its attempt synchronously addressable.
   * @param input - Host-validated source, workspace, edit, and stable retry key.
   * @returns the new attempt session id; rejection leaves selection unchanged.
   */
  revise(input: PromptRevisionRequest): Promise<SessionId>
  /**
   * View or reference a stored path in the same session.
   * @param sessionId - Owning session.
   * @param versionId - Stored path.
   * @param mode - View selection or logged reference injection.
   * @returns Host acknowledgement and refreshed session metadata.
   */
  selectVersion(sessionId: SessionId, versionId: import('@hydraharness/harness-session/types').SessionVersionId, mode?: 'view' | 'reference'): Promise<void>
  /**
   * Register a per-session standard-props provider (hooks become `use<Name>`
   * selector hooks on the render side; props spread verbatim).
   * @param descriptor - static member roster plus per-session resolver.
   * @returns disposer removing the provider.
   */
  provide(descriptor: SessionProvideDescriptor): () => void
  /**
   * Resolve an Agent-scoped context view (use-and-discard).
   * @param id - session id.
   * @returns scoped ctx, or undefined for a session neither listed nor already scoped.
   */
  scope(id: SessionId): AgentContext | undefined
  /**
   * Read the Agent scope tag off a context (service-method boundary: fetch
   * bundles must reach scope resolution through ctx.sessions).
   * @param ctx - any client context.
   * @returns the session id, or undefined on root contexts.
   */
  scopeOf(ctx: Context): SessionId | undefined
  /**
   * Resolve the session face behind an Agent-scoped context.
   * @param ctx - an Agent-scoped context.
   * @returns the session face, or undefined when the ctx is untagged or its scope was pruned.
   */
  sessionOf(ctx: Context): SessionFace | undefined
  /**
   * Resolve the stable session binding (scope-addressed assembly feed).
   * @param id - session id.
   * @returns binding, or undefined for a session neither listed nor already scoped.
   */
  binding(id: SessionId): SessionBinding | undefined
}
