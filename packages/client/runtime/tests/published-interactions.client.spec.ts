import { describe, expect, it, vi } from 'vitest'
import type { RpcId, SessionId } from '@hydraharness/harness-api-remotes/client'
import { PendingWait } from '../src/client/sessions/pending.ts'
import { Session } from '../src/client/sessions/session.ts'
import { FakeApiClient, fakeRemote } from './fake-api.client.ts'

const SID = 'publication-session' as SessionId
function wait(sessionId = SID) {
  return new PendingWait('question', 'publication-rpc' as RpcId, sessionId,
    { questions: [{ id: 'q', question: 'A question' }] }, vi.fn(async () => ({ accepted: true as const })))
}

describe('feature-owned composer publications', () => {
  it('withdraws the exact publication without settling its Host response carrier', async () => {
    const session = new Session(SID, new FakeApiClient(), fakeRemote())
    const interaction = wait()
    const first = session.publishInteraction(interaction)
    const second = session.publishInteraction(interaction)
    first()
    expect(session.getSnapshot().pending).toEqual([interaction])
    second()
    expect(session.getSnapshot().pending).toEqual([])
    await expect(interaction.respond({ ok: false, error: { code: 'cancelled', message: 'test', details: {} } })).resolves.toEqual({ accepted: true })
  })

  it('rejects a publication attributed to another conversation', () => {
    const session = new Session(SID, new FakeApiClient(), fakeRemote())
    expect(() => session.publishInteraction(wait('foreign-session' as SessionId))).toThrow('another session')
    expect(session.getSnapshot().pending).toEqual([])
  })
})
