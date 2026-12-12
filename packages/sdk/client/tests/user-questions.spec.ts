import { fileURLToPath } from 'node:url'
import { afterEach, expect, it } from 'vitest'
import {
  HarnessClient, HydraHarness, JsonRpcResponseError, TransportClosedError,
  type HarnessClientOptions, type SdkUserQuestionRequest, type SdkUserQuestionResult,
} from '../src/index.ts'

const runtime = fileURLToPath(new URL('./user-questions-runtime.ts', import.meta.url))
const clients: HarnessClient[] = []
afterEach(async () => { for (const client of clients.splice(0)) await client.close() })

function client(onUserQuestion?: HarnessClientOptions['onUserQuestion']): HarnessClient {
  const value = new HarnessClient({ command: process.execPath, args: [runtime],
    ...onUserQuestion === undefined ? {} : { onUserQuestion }, shutdownTimeoutMs: 500 })
  clients.push(value)
  return value
}

function question(sessionId = 'session', requestId = 'request'): SdkUserQuestionRequest {
  return { sessionId, requestId, questions: [{ id: 'review', question: 'Approve this plan?',
    detail: '# Plan', options: [{ label: 'Approve' }, { label: 'Revise' }], intent: { kind: 'plan-review', approve: 'Approve' } }] }
}

it('advertises questions only with a callback and preserves sessionQuery negotiation', async () => {
  for (const enabled of [false, true]) {
    const value = client(enabled ? async () => ({ cancelled: true }) : undefined)
    await value.initialize({ cwd: process.cwd(), capabilities: { sessionQuery: true, userQuestions: true } })
    expect(value.supportsSessionQuery).toBe(true)
    expect(await value.request('test.initialized')).toEqual({ cwd: process.cwd(), capabilities: {
      sessionQuery: true, ...enabled ? { userQuestions: true } : {},
    } })
  }
})

it('forwards the high-level callback and carries plan intent and answers without translation', async () => {
  const seen: SdkUserQuestionRequest[] = []
  const harness = new HydraHarness({ launch: { command: process.execPath, args: [runtime] },
    onUserQuestion: async (request, { signal }) => {
      expect(signal.aborted).toBe(false)
      seen.push(request)
      return { answers: request.questions.map(item => ({ id: item.id, selected: [item.intent?.approve ?? 'Revise'] })) }
    } })
  clients.push(harness.client)
  await harness.start()
  const request = question()
  expect(await harness.client.request('test.ask', request)).toEqual({ answers: [{ id: 'review', selected: ['Approve'] }] })
  expect(seen).toEqual([request])
})

it('keeps generic runtime handlers separate from native questions and rejects unhandled requests', async () => {
  const value = client(async () => ({ cancelled: true }))
  expect(() => { value.onRequest(async () => ({})) }).toThrow('start the SDK client')
  await value.initialize({ cwd: process.cwd() })
  await expect(value.request('test.generic', {})).rejects.toBeInstanceOf(JsonRpcResponseError)
  value.onRequest(async (method, params) => ({ method, params }))
  expect(await value.request('test.generic', { extra: 'value' })).toEqual({ method: 'test.additional', params: { extra: 'value' } })
  expect(await value.request('test.ask', question())).toEqual({ cancelled: true })
  await value.close()
  expect(() => { value.onRequest(async () => ({})) }).toThrow(TransportClosedError)
})

it('cancels only the exact session/request pair and ignores a late callback result', async () => {
  const entered = Promise.withResolvers<AbortSignal>()
  const answer = Promise.withResolvers<SdkUserQuestionResult>()
  const value = client(async (_request, { signal }) => { entered.resolve(signal); return answer.promise })
  await value.initialize({ cwd: process.cwd() })
  const pending = value.request('test.ask', question()).then(() => null, (error: unknown) => error)
  const signal = await entered.promise
  await value.request('test.cancel', { sessionId: 'other-session', requestId: 'request' })
  expect(signal.aborted).toBe(false)
  await value.request('test.cancel', { sessionId: 'session', requestId: 'other-request' })
  expect(signal.aborted).toBe(false)
  await value.request('test.cancel', { sessionId: 'session', requestId: 'request' })
  expect(signal.aborted).toBe(true)
  expect(await pending).toBeInstanceOf(JsonRpcResponseError)
  answer.resolve({ answers: [{ id: 'review', selected: ['Approve'] }] })
  expect(await value.request('test.responses')).toEqual({ 'server-1': 1 })
})

it('allows equal request IDs in different sessions and rejects a duplicate live pair', async () => {
  const entered = Promise.withResolvers<undefined>()
  const answers = new Map<string, ReturnType<typeof Promise.withResolvers<SdkUserQuestionResult>>>()
  const value = client(async (request) => {
    const answer = Promise.withResolvers<SdkUserQuestionResult>()
    answers.set(request.sessionId, answer)
    if (answers.size === 2) entered.resolve(undefined)
    return answer.promise
  })
  await value.initialize({ cwd: process.cwd() })
  const first = value.request('test.ask', question('first'))
  const second = value.request('test.ask', question('second'))
  await entered.promise
  await expect(value.request('test.ask', question('first'))).rejects.toThrow('duplicate user-question')
  answers.get('first')?.resolve({ cancelled: true })
  answers.get('second')?.resolve({ answers: [{ id: 'review', selected: ['Revise'] }] })
  expect(await first).toEqual({ cancelled: true })
  expect(await second).toEqual({ answers: [{ id: 'review', selected: ['Revise'] }] })
})

it.each(['close', 'exit'] as const)('aborts slow callbacks when the client/runtime ends (%s)', async (operation) => {
  const entered = Promise.withResolvers<AbortSignal>()
  const value = client(async (_request, { signal }) => { entered.resolve(signal); return new Promise(() => {}) })
  await value.initialize({ cwd: process.cwd() })
  const pending = value.request('test.ask', question()).then(() => null, (error: unknown) => error)
  const signal = await entered.promise
  if (operation === 'close') await value.close()
  else await value.request('test.exit')
  expect(await pending).toBeInstanceOf(Error)
  expect(signal.aborted).toBe(true)
})

it('rejects malformed questions before application callbacks run', async () => {
  let called = false
  const value = client(async () => { called = true; return { cancelled: true } })
  await value.initialize({ cwd: process.cwd() })
  for (const invalid of [{ requestId: '', sessionId: 'session', questions: [] }, { ...question(), questions: [{ id: 'x', prompt: 'wrong field' }] }]) {
    await expect(value.request('test.ask', invalid)).rejects.toThrow('requires requestId, sessionId, and questions')
  }
  expect(called).toBe(false)
})

it('does not route native questions to the generic handler when the callback is absent', async () => {
  const value = client()
  await value.initialize({ cwd: process.cwd() })
  value.onRequest(async () => ({ cancelled: true }))
  await expect(value.request('test.ask', question())).rejects.toThrow('requires an onUserQuestion callback')
})

it('cleans up a failed callback so its request identity can be used again', async () => {
  let attempts = 0
  const value = client(async () => {
    if (++attempts === 1) throw new Error('application question failed')
    return { cancelled: true }
  })
  await value.initialize({ cwd: process.cwd() })
  await expect(value.request('test.ask', question())).rejects.toThrow('application question failed')
  expect(await value.request('test.ask', question())).toEqual({ cancelled: true })
})
