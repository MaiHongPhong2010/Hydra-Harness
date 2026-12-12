/** Credential-free native connector account views. */

/** One registered connector account and its acknowledged operation state. */
export interface AccountView {
  id: string
  packageName: string
  title: string
  hint: string
  state: 'unchecked' | 'connected' | 'disconnected' | 'not-installed' | 'unconfigured' | 'signed-out' | 'unverified'
  /** The MCP grant requires renewed consent before tools can connect. */
  reauthorizationReason?: 'scope' | 'rejected' | 'expired' | 'binding'
  botId?: string
  appId?: string
  userName?: string
  operations: Array<{ id: string; label: string; confirmation?: 'replace-bot' | 'replace-app' | 'sign-out' }>
  active?: {
    id: string
    operation: string
    phase: 'running' | 'cancelling'
    stage?: 'preparing' | 'authorizing' | 'checking' | 'configuring' | 'verifying' | 'signing-out'
    cancellable: boolean
    authorizationUrl?: string
  }
  lastOutcome?: {
    operation: string
    status: 'succeeded' | 'failed' | 'cancelled'
    error?: { code: string; exitCode?: number }
  }
}

/** Account operations supplied by the local Host. */
export interface AccountApi {
  list: (signal: AbortSignal) => Promise<AccountView[]>
  start: (id: string, operation: string, signal: AbortSignal, confirmed?: boolean) => Promise<AccountView[]>
  cancel: (id: string, operationId: string, signal: AbortSignal) => Promise<AccountView[]>
  /** Follow snapshots until EOF or cancellation; false selects polling, denied stops automatic requests. */
  watch?: (signal: AbortSignal, receive: (accounts: AccountView[]) => void) => Promise<boolean | 'denied'>
}

/** Observable browser state retained while Settings is mounted or hidden. */
export interface AccountState {
  accounts: AccountView[]
  pending: string[]
  authorizationIds: string[]
  error: boolean
}
