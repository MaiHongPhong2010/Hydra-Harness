/** Native root-owned Team projection shared by the menu and read-only board. */
import type {} from '@hydraharness/harness-session-projection/types'

/** One shared task, including Host-derived readiness and advisory write conflicts. */
export interface AgentTeamTaskView {
  readonly id: string
  readonly revision: number
  readonly subject: string
  readonly description: string
  readonly status: 'pending' | 'in_progress' | 'completed' | 'deleted'
  readonly blockedBy: string[]
  readonly writeScopes: string[]
  readonly ownerId?: string
  readonly ownerName?: string
  readonly ready: boolean
  readonly writeScopeWarnings: string[]
}

/** Saved root selection and task values; failures retain the last valid board. */
export interface TeamProjection {
  readonly enabled: boolean
  readonly tasks: AgentTeamTaskView[]
  readonly failure?: string
}

declare module '@hydraharness/harness-session-projection/types' {
  interface SessionProjectionMap {
    /** Shared Team mode and tasks of this root Session. */
    agentTeam: TeamProjection
  }
}
