/** Same-origin Schedule transport and one shared observable Host catalog. */
import type { Task } from './types.ts'

/** Native Host Schedule RPC names. */
export type Method = 'catalog' | 'create' | 'edit' | 'run' | 'history' | 'deleteInactive' | 'deliveryLimits'

/** Accepted RPC function, injectable for source tests. */
export type Request = (method: Method, payload: Record<string, unknown>) => Promise<unknown>

/** Catalog data remains authoritative after failed reads or writes. */
export interface CatalogSnapshot { tasks: readonly Task[]; loading: boolean; error: string | null; available: boolean | null }

/** Shared Schedule catalog and acknowledged HTTP actions. */
export interface Controller {
  source: { getSnapshot(this: void): CatalogSnapshot; subscribe(this: void, listener: () => void): () => void }
  refresh(): Promise<void>
  probe(): Promise<boolean>
  mutate(method: Exclude<Method, 'catalog' | 'history' | 'deliveryLimits'>, payload: Record<string, unknown>): Promise<unknown>
  read: Request
  dispose(): void
}

/**
 * Send one native Host request and unwrap its correlated result.
 * @param method - Schedule operation.
 * @param payload - operation arguments.
 * @returns the acknowledged result value.
 */
export async function request(method: Method, payload: Record<string, unknown>): Promise<unknown> {
  const name = `schedule.${method}`
  const rpcId = crypto.randomUUID()
  const response = await fetch(`/api/${name}`, { method: 'POST', headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ type: 'client-request', method: name, rpcId, payload }) })
  if (!response.ok) throw new Error(`Schedule request failed (${response.status}).`)
  const envelope: unknown = await response.json()
  if (!isObject(envelope) || envelope.rpcId !== rpcId || envelope.type !== 'server-response' || !isObject(envelope.result)) throw new Error('Invalid Schedule response.')
  const result = envelope.result
  if (result.ok !== true) {
    const error = isObject(result.error) ? result.error : {}
    throw new Error(typeof error.message === 'string' ? error.message : 'Schedule request was rejected.')
  }
  return result.value
}

/**
 * Narrow untrusted JSON objects.
 * @param value - decoded HTTP value.
 * @returns whether string-keyed fields can be read.
 */
export function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function validTarget(value: unknown): boolean {
  if (!isObject(value) || !['session', 'new_once', 'new'].includes(String(value.kind))) return false
  if (value.kind === 'session') return typeof value.sessionId === 'string' && value.sessionId !== ''
  const create = value.create
  return create === undefined || isObject(create)
    && ['cwd', 'agentPreset'].every(key => create[key] === undefined || typeof create[key] === 'string')
}

function catalog(value: unknown): Task[] {
  if (!Array.isArray(value) || value.some(item => !isObject(item)
    || !['id', 'title', 'prompt', 'kind', 'scheduledAt'].every(key => typeof item[key] === 'string')
    || !['after', 'at', 'every', 'daily', 'weekly', 'cron', 'rrule'].includes(String(item.kind))
    || !['active', 'paused', 'ended'].includes(String(item.status))
    || !Number.isFinite(Date.parse(String(item.scheduledAt)))
    || ['updatedAt', 'deliveryFloorEndsAt', 'time', 'timeZone', 'expression', 'rrule'].some(key => item[key] !== undefined && typeof item[key] !== 'string')
    || item.weekdays !== undefined && (!Array.isArray(item.weekdays)
      || item.weekdays.some(day => !Number.isInteger(day) || day < 1 || day > 7))
    || !validTarget(item.target))) throw new Error('Invalid Schedule catalog.')
  const tasks = value as Task[]
  if (new Set(tasks.map(item => item.id)).size !== tasks.length) throw new Error('Duplicate Schedule task identity.')
  return tasks
}

/**
 * Own one catalog shared by all Schedule entries; stale responses cannot replace newer reads.
 * @param send - native transport or a deterministic test transport.
 * @returns the observable source and acknowledged mutation methods.
 */
export function createController(send: Request = request): Controller {
  let snapshot: CatalogSnapshot = { tasks: [], loading: false, error: null, available: null }
  const listeners = new Set<() => void>()
  let generation = 0
  let probeGeneration = 0
  const publish = (next: CatalogSnapshot): void => { snapshot = next; for (const listener of listeners) listener() }
  const refresh = async (): Promise<void> => {
    const current = ++generation
    publish({ ...snapshot, loading: true, error: null })
    try {
      const tasks = catalog(await send('catalog', {}))
      if (current === generation) publish({ ...snapshot, tasks, loading: false, error: null })
    } catch (error: unknown) {
      if (current === generation) publish({ ...snapshot, loading: false, error: error instanceof Error ? error.message : 'Unable to load tasks.' })
    }
  }
  return {
    source: {
      getSnapshot: () => snapshot,
      subscribe(listener: () => void) { listeners.add(listener); return () => { listeners.delete(listener) } },
    },
    refresh,
    async probe(): Promise<boolean> {
      const current = ++probeGeneration
      let available = false
      try { available = isObject(await send('deliveryLimits', {})) }
      catch (_error: unknown) { /* A missing native RPC hides this adapter on older Hosts. */ }
      if (current === probeGeneration) publish({ ...snapshot, available })
      return available
    },
    async mutate(method: Exclude<Method, 'catalog' | 'history' | 'deliveryLimits'>, payload: Record<string, unknown>): Promise<unknown> {
      try { const result = await send(method, payload); await refresh(); return result }
      catch (error: unknown) { await refresh(); throw error }
    },
    read: send,
    dispose() { generation++; probeGeneration++; listeners.clear() },
  }
}
