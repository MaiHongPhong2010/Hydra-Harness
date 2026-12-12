import { afterEach, describe, expect, it, vi } from 'vitest'
import type { ClientResponse, IApiClient, SessionId } from '@hydraharness/harness-api-remotes/client'
import { PendingWait } from '@hydraharness/harness-client-runtime/client'
import { RpcId } from '@hydraharness/harness-client-connection/client'
import { QuestionCard } from '../src/client/question-card.ts'

type CallId = NonNullable<PendingWait<'question'>['payload']['wait']>['callId']
const SID = 'question-session' as SessionId
const CALL = 'question-call' as CallId
const questions = [{ id: 'q', question: 'Which option?', options: [{ label: 'A' }] }]
const answer = { answers: [{ id: 'q', selected: ['A'] }] }
afterEach(() => { vi.useRealTimers() })

function bench(timed = true) {
  const signals: AbortSignal[] = []
  const attachWait = vi.fn((_payload: unknown, signal: AbortSignal) => ({
    async *[Symbol.asyncIterator]() {
      signals.push(signal)
      yield { remainingMs: 2000 }
      await new Promise<void>((resolve) => { signal.addEventListener('abort', () => { resolve() }, { once: true }) })
    },
  }))
  const lateAnswer = vi.fn(async () => ({ result: { ok: true, value: { accepted: true } } }))
  const api = { userQuestions: { attachWait, answer: lateAnswer } } as unknown as IApiClient
  const respond = vi.fn(async (_message: ClientResponse) => ({ accepted: true as const }))
  const wait = new PendingWait('question', RpcId('question-rpc'), SID, {
    questions, wait: { callId: CALL, ...(timed ? { timed: true as const } : {}) },
  }, respond)
  const withdraw = vi.fn()
  const publish = vi.fn(() => withdraw)
  const card = new QuestionCard(SID, CALL, questions, api, publish)
  card.attach(wait)
  return { card, wait, attachWait, lateAnswer, respond, publish, withdraw, signals }
}

describe('persistent timed question', () => {
  it('claims only once while visible, releases on close, and retains drafts on reopen', async () => {
    const b = bench()
    b.card.reveal()
    await Promise.resolve()
    b.card.reveal()
    expect(b.attachWait).toHaveBeenCalledTimes(1)
    b.card.drafts = [{ selected: ['A'], custom: 'Retained', skipped: false }]
    b.card.hide()
    expect(b.signals[0]?.aborted).toBe(true)
    expect(b.respond).not.toHaveBeenCalled()
    b.card.reveal()
    await Promise.resolve()
    expect(b.attachWait).toHaveBeenCalledTimes(2)
    expect(b.card.drafts?.[0]?.custom).toBe('Retained')
    b.card.hide()
  })

  it('expires once through ASK_TIMED_OUT and routes the continued answer through late admission', async () => {
    vi.useFakeTimers()
    const b = bench()
    b.card.reveal()
    await vi.advanceTimersByTimeAsync(3000)
    expect(b.respond).toHaveBeenCalledTimes(1)
    expect(b.respond.mock.calls[0]?.[0]).toMatchObject({ result: { ok: false, error: { code: 'ASK_TIMED_OUT' } } })
    b.card.state = 'continued'
    b.card.attach(undefined)
    await b.card.answer(answer)
    expect(b.lateAnswer).toHaveBeenCalledWith({ sessionId: SID, callId: CALL, answer })
    b.card.hide()
  })

  it('holds while focused, resumes on blur, and preserves an edited draft without expiry', async () => {
    vi.useFakeTimers()
    const b = bench()
    b.card.reveal()
    await vi.advanceTimersByTimeAsync(500)
    b.card.focus()
    await vi.advanceTimersByTimeAsync(5000)
    expect(b.respond).not.toHaveBeenCalled()
    b.card.blur()
    expect(b.card.deadline).toBeGreaterThan(Date.now())
    b.card.engage()
    await vi.advanceTimersByTimeAsync(5000)
    expect(b.respond).not.toHaveBeenCalled()
    b.card.hide()
  })

  it('explicit Continue withdraws only after Host acceptance', async () => {
    const b = bench()
    b.card.reveal()
    await b.card.continue(true)
    expect(b.respond).toHaveBeenCalledTimes(1)
    expect(b.signals[0]?.aborted).toBe(true)
    expect(b.lateAnswer).not.toHaveBeenCalled()
  })

  it('leaves indefinite question waits without claims or timed continuation', async () => {
    const b = bench(false)
    b.card.reveal()
    await b.card.continue(true)
    expect(b.attachWait).not.toHaveBeenCalled()
    expect(b.respond).not.toHaveBeenCalled()
    await b.card.answer(answer)
    expect(b.respond).toHaveBeenCalledWith(expect.objectContaining({ result: { ok: true, value: { sessionId: SID, answer } } }))
    b.card.hide()
  })

  it('retains the draft when late admission rejects a stale answer', async () => {
    const b = bench()
    b.card.state = 'continued'
    b.card.attach(undefined)
    b.lateAnswer.mockResolvedValueOnce({ result: { ok: true, value: { accepted: false } } })
    b.card.drafts = [{ selected: ['A'], custom: '', skipped: false }]
    await expect(b.card.answer(answer)).rejects.toThrow('no longer answerable')
    expect(b.card.drafts[0]?.selected).toEqual(['A'])
  })

  it('uses authoritative late admission for a projected open call with no live carrier', async () => {
    const b = bench()
    b.card.attach(undefined)
    await b.card.answer(answer)
    expect(b.lateAnswer).toHaveBeenCalledOnce()
    expect(b.respond).not.toHaveBeenCalled()
  })
})
