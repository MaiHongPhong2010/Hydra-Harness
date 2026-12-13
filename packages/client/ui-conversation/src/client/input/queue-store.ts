/** Stable queue projection over the session snapshot, owned by the input consumer. */
import type { ObservableSnapshot, SessionFace } from '@hydraharness/harness-client-runtime/client'
import type { QueueRow } from '../contract/queue.ts'

/**
 * Project a session's transient inbox rows as a bare observable (subscribe/getSnapshot).
 * The session owns the queue array and subscriptions; this projection does not copy either.
 * @param session - the resident session face.
 * @returns the queue read face (snapshot reference stable while the queue is unchanged).
 */
export function queueReadFaceOf(session: SessionFace): ObservableSnapshot<readonly QueueRow[]> {
  return {
    getSnapshot: () => session.getSnapshot().queue,
    subscribe: fn => session.subscribe(fn),
  }
}
