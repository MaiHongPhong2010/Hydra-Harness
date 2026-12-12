/** Correlated native account requests and validation of their credential-free responses. */
import type { ClientTransportHooks } from '@hydraharness/harness-client-connection/client'
import type { AccountApi, AccountView } from './types.ts'

function object(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function text(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 8192
}

function operation(value: unknown): value is AccountView['operations'][number] {
  return object(value) && text(value.id) && text(value.label)
    && (value.confirmation === undefined || value.confirmation === 'replace-bot'
      || value.confirmation === 'replace-app' || value.confirmation === 'sign-out')
}

/**
 * Admit an authorization URL supplied by the Host for an explicit browser click.
 * @param value - offered URL.
 * @param accountId - registered account whose MCP issuer may use literal loopback HTTP.
 * @returns the normalized accepted URL when it has no embedded credentials.
 */
export function authorizationUrl(value: string | undefined, accountId?: string): string | undefined {
  if (value === undefined || value.length > 8192) return undefined
  try {
    const url = new URL(value)
    const localMcp = accountId?.startsWith('mcp:') === true && url.protocol === 'http:'
      && (url.hostname === '127.0.0.1' || url.hostname === '[::1]')
    return (url.protocol === 'https:' || localMcp) && url.username === '' && url.password === '' ? url.href : undefined
  } catch {
    return undefined
  }
}

function account(value: unknown): value is AccountView {
  if (!object(value) || !text(value.id) || !text(value.packageName) || !text(value.title)
    || typeof value.hint !== 'string' || value.hint.length > 8192
    || (value.botId !== undefined && !text(value.botId))
    || (value.appId !== undefined && !text(value.appId))
    || (value.userName !== undefined && !text(value.userName))
    || !['unchecked', 'connected', 'disconnected', 'not-installed', 'unconfigured', 'signed-out', 'unverified'].includes(String(value.state))
    || !Array.isArray(value.operations) || value.operations.length > 32
    || !value.operations.every(operation)
    || new Set(value.operations.map(entry => entry.id)).size !== value.operations.length) return false
  if (value.reauthorizationReason !== undefined && (!value.id.startsWith('mcp:') || value.state !== 'disconnected'
    || typeof value.reauthorizationReason !== 'string'
    || !['scope', 'rejected', 'expired', 'binding'].includes(value.reauthorizationReason))) return false
  if (value.active !== undefined) {
    const active = value.active
    if (!object(active) || !text(active.id) || !text(active.operation)
      || !['running', 'cancelling'].includes(String(active.phase)) || typeof active.cancellable !== 'boolean'
      || (active.stage !== undefined && (typeof active.stage !== 'string'
        || !['preparing', 'authorizing', 'checking', 'configuring', 'verifying', 'signing-out'].includes(active.stage)))
      || (active.authorizationUrl !== undefined && typeof active.authorizationUrl !== 'string')) return false
  }
  if (value.lastOutcome !== undefined) {
    const outcome = value.lastOutcome
    if (!object(outcome) || !text(outcome.operation) || !['succeeded', 'failed', 'cancelled'].includes(String(outcome.status))) return false
    if (outcome.error !== undefined && (!object(outcome.error) || !text(outcome.error.code)
      || (outcome.error.exitCode !== undefined && !Number.isSafeInteger(outcome.error.exitCode)))) return false
  }
  return true
}

function accounts(value: unknown): AccountView[] {
  if (!Array.isArray(value) || value.length > 256 || !value.every(account)
    || new Set(value.map(entry => entry.id)).size !== value.length) throw new Error('Invalid connector account response.')
  return value
}

async function request(method: string, payload: Record<string, string | boolean>, signal: AbortSignal): Promise<AccountView[]> {
  const rpcId = crypto.randomUUID()
  const custom = (globalThis as { __HYDRA_TRANSPORT__?: ClientTransportHooks }).__HYDRA_TRANSPORT__?.fetch
  const response = await (custom ?? fetch)(new URL('api/' + method, document.baseURI), {
    method: 'POST', signal, headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ type: 'client-request', method, rpcId, payload }),
  })
  if (!response.ok) throw new Error('Connector account request failed.')
  const envelope: unknown = await response.json()
  if (!object(envelope) || envelope.type !== 'server-response' || envelope.rpcId !== rpcId
    || !object(envelope.result) || envelope.result.ok !== true || !object(envelope.result.value)) {
    throw new Error('Connector account request failed.')
  }
  return accounts(envelope.result.value.accounts)
}

async function watch(signal: AbortSignal, receive: (accounts: AccountView[]) => void): Promise<boolean | 'denied'> {
  const custom = (globalThis as { __HYDRA_TRANSPORT__?: ClientTransportHooks }).__HYDRA_TRANSPORT__?.fetch
  const response = await (custom ?? fetch)(new URL('api/connectorAccounts/watch', document.baseURI), {
    method: 'POST', signal, credentials: 'same-origin', mode: 'same-origin', redirect: 'error', cache: 'no-store',
    headers: { accept: 'application/x-ndjson' },
  })
  if ([404, 405, 501].includes(response.status)) {
    await response.body?.cancel()
    return false
  }
  if (response.status === 401 || response.status === 403) {
    await response.body?.cancel()
    return 'denied'
  }
  if (!response.ok || response.headers.get('content-type')?.split(';', 1)[0]?.trim().toLowerCase() !== 'application/x-ndjson'
    || response.body === null) {
    await response.body?.cancel()
    throw new Error('Connector account updates are unavailable.')
  }
  const reader = response.body.getReader()
  const decoder = new TextDecoder('utf-8', { fatal: true })
  const cancel = (): void => { void reader.cancel().catch(() => {}) }
  signal.addEventListener('abort', cancel, { once: true })
  let pending = ''
  const maxFrameBytes = 4 * 1024 * 1024
  try {
    while (!signal.aborted) {
      const chunk = await reader.read()
      pending += decoder.decode(chunk.value, { stream: !chunk.done })
      let newline: number
      while ((newline = pending.indexOf('\n')) !== -1) {
        const line = pending.slice(0, newline)
        pending = pending.slice(newline + 1)
        if (new TextEncoder().encode(line).length > maxFrameBytes) throw new Error('Connector account update exceeds its limit.')
        if (line.trim() === '') continue
        const frame: unknown = JSON.parse(line)
        if (!object(frame)) throw new Error('Invalid connector account response.')
        // The signal may change while reader.read() awaits despite TypeScript's loop narrowing.
        // oxlint-disable-next-line typescript/no-unnecessary-condition
        if (!signal.aborted) receive(accounts(frame.accounts))
      }
      if (new TextEncoder().encode(pending).length > maxFrameBytes) throw new Error('Connector account update exceeds its limit.')
      if (chunk.done) {
        if (pending.trim() !== '') throw new Error('Incomplete connector account update.')
        return true
      }
    }
    return true
  } finally {
    signal.removeEventListener('abort', cancel)
    await reader.cancel().catch(() => {})
    reader.releaseLock()
  }
}

/** Local account controls used by the lifetime-owned browser controller. */
export const api: AccountApi = {
  list: signal => request('connectorAccounts/list', {}, signal),
  start: (id, operation, signal, confirmed) => request('connectorAccounts/start', { id, operation, ...(confirmed === true ? { confirmed: true } : {}) }, signal),
  cancel: (id, operationId, signal) => request('connectorAccounts/cancel', { id, operationId }, signal),
  watch,
}
