import { Context } from '@hydraharness/cordis'
import { describe, expect, it } from 'vitest'
import { PendingWait } from '@hydraharness/harness-client-runtime/client'
import type { RpcId } from '@hydraharness/harness-api-remotes/client'
import { TestSessions } from '../src/sessions.ts'

describe('fixture interaction publications', () => {
  it('publishes and withdraws the exact carrier without settling it', async () => {
    const ctx = new Context()
    const sessions = new TestSessions(async (run) => { await run() }, ctx)
    const id = await sessions.add({ id: 'question-fixture' })
    const carrier = new PendingWait('question', 'fixture-rpc' as RpcId, id,
      { questions: [{ id: 'q', question: 'Which option?' }] }, async () => ({ accepted: true }))
    const first = sessions.publishInteraction(carrier)
    const second = sessions.publishInteraction(carrier)
    first()
    expect(sessions.binding(id)?.session.getSnapshot().pending).toEqual([carrier])
    second()
    expect(sessions.binding(id)?.session.getSnapshot().pending).toEqual([])
    await expect(carrier.respond({ ok: false, error: { code: 'cancelled', message: 'test', details: {} } })).resolves.toEqual({ accepted: true })
    sessions.clear()
  })
})
