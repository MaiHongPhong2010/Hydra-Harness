/** Generation-scoped desktop metadata and explicit native file gestures. */
import { isPresentedHost, presentedFileUrl, type PresentedHost } from '../presented.ts'

type Phase = 'opening' | 'revealing' | 'opened' | 'revealed' | 'error'
interface PresentedState {
  readonly host: PresentedHost | null | 'error'
  readonly requests: Readonly<Record<string, Phase>>
}

interface PresentedOpenController {
  state: {
    getSnapshot(this: void): PresentedState
    subscribe(this: void, listener: () => void): () => void
  }
  loadHost(this: void): Promise<void>
  open(this: void, sessionId: string, seq: number, index: number, action: 'open' | 'reveal'): Promise<void>
  reset(): void
  dispose(): Promise<void>
}

/**
 * Own abortable requests and stable snapshots for one plugin mount.
 * @returns observable gesture state and callbacks over persisted coordinates.
 */
export function createPresentedOpenController(): PresentedOpenController {
  let snapshot: PresentedState = { host: null, requests: {} }
  const listeners = new Set<() => void>()
  const pending = new Map<string, { abort: AbortController; done: Promise<void> }>()
  let disposed = false
  const publish = (next: PresentedState): void => {
    snapshot = next
    for (const listener of listeners) listener()
  }
  const perform = (key: string, request: (signal: AbortSignal) => Promise<void>): Promise<void> => {
    if (disposed) return Promise.resolve()
    const existing = pending.get(key)
    if (existing !== undefined) return existing.done
    const abort = new AbortController()
    const done = request(abort.signal).finally(() => {
      if (pending.get(key)?.abort === abort) pending.delete(key)
    })
    pending.set(key, { abort, done })
    return done
  }
  const reset = (): void => {
    for (const request of pending.values()) request.abort.abort()
    pending.clear()
    publish({ host: null, requests: {} })
  }
  const loadHost = (): Promise<void> => perform('host', async (signal) => {
    try {
      const response = await fetch('api/present.host', {
        signal, credentials: 'same-origin', mode: 'same-origin', redirect: 'error', cache: 'no-store',
      })
      if (!response.ok) throw new Error('present host unavailable')
      const host: unknown = await response.json()
      if (!isPresentedHost(host)) throw new Error('invalid present host')
      if (!signal.aborted) publish({ ...snapshot, host })
    } catch {
      if (!signal.aborted) publish({ ...snapshot, host: 'error' })
    }
  })
  const open = (sessionId: string, seq: number, index: number, action: 'open' | 'reveal'): Promise<void> => {
    const url = presentedFileUrl(sessionId, seq, index)
    return perform(url, async (signal) => {
      publish({ ...snapshot, requests: { ...snapshot.requests, [url]: action === 'open' ? 'opening' : 'revealing' } })
      try {
        const response = await fetch(`${url}&action=${action}`, {
          method: 'POST', signal, credentials: 'same-origin', mode: 'same-origin', redirect: 'error',
        })
        if (!response.ok) throw new Error('present action failed')
        if (!signal.aborted) publish({ ...snapshot, requests: {
          ...snapshot.requests, [url]: action === 'open' ? 'opened' : 'revealed',
        } })
      } catch {
        if (!signal.aborted) publish({ ...snapshot, requests: { ...snapshot.requests, [url]: 'error' } })
      }
    })
  }
  return {
    state: {
      getSnapshot: () => snapshot,
      subscribe: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } },
    },
    loadHost,
    open,
    reset,
    async dispose(): Promise<void> {
      disposed = true
      const finishing = [...pending.values()].map(request => request.done)
      reset()
      await Promise.all(finishing)
      listeners.clear()
    },
  }
}
