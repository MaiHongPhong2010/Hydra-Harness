import { Context } from '@hydraharness/cordis'
import { describe, expect, it } from 'vitest'
import { PendingWait } from '@hydraharness/harness-client-runtime/client'
import type { RpcId } from '@hydraharness/harness-api-remotes/client'
import { TestSessions } from '../src/sessions.ts'

describe('fixture interaction publications', () => {
  it('withdraws one interaction while retaining another published in the same session', async () => {
    const sessions = new TestSessions(async (run) => { await run() }, new Context())
    const id = await sessions.add({ id: 'multiple-questions' })
    const first = new PendingWait('question', 'first-rpc' as RpcId, id,
      { questions: [{ id: 'first', question: 'First question?' }] }, async () => ({ accepted: true }))
    const second = new PendingWait('question', 'second-rpc' as RpcId, id,
      { questions: [{ id: 'second', question: 'Second question?' }] }, async () => ({ accepted: true }))
    const removeFirst = sessions.publishInteraction(first)
    const removeSecond = sessions.publishInteraction(second)
    removeFirst()
    expect(sessions.binding(id)?.session.getSnapshot().pending).toEqual([second])
    removeSecond()
    expect(sessions.binding(id)?.session.getSnapshot().pending).toEqual([])
    sessions.clear()
  })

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
