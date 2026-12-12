import { describe, expect, it, vi } from 'vitest'
import { createSnapshotStore, PendingWait } from '@hydraharness/harness-client-runtime/client'
import { RpcId } from '@hydraharness/harness-client-connection/client'
import type { SessionId } from '@hydraharness/harness-api-remotes/client'
import { installQuestionCards } from '../src/client/question-cards.ts'
import type { QuestionCard } from '../src/client/question-card.ts'

const questions = [{ id: 'q', question: 'Choose', options: [{ label: 'A' }] }]
function session(id: string) {
  const state = createSnapshotStore({ pending: [] as PendingWait<'question'>[] })
  const projection = createSnapshotStore<{ active: { callId: string; questions: typeof questions; state: 'open' | 'continued' }[] } | undefined>(undefined)
  const stopped = vi.fn()
  return { state, projection, stopped, value: {
    getSnapshot: () => state.getSnapshot(),
    subscribe: (fn: () => void) => { const stop = state.subscribe(fn); return () => { stopped(); stop() } },
    projections: { faceOf: () => projection },
  }, wait(call: string, keyed = true) {
    return new PendingWait('question', RpcId(call), id as SessionId,
      { questions, ...(keyed ? { wait: { callId: call } } : {}) } as never, async () => ({ accepted: true as const }))
  } }
}

function bench() {
  const a = session('a'), b = session('b')
  const list = createSnapshotStore<{ byId: Record<string, { id: string }> }>({ byId: { a: { id: 'a' }, b: { id: 'b' }, unbound: { id: 'unbound' } } })
  const visible = new Map<string, QuestionCard>()
  let panels: { reveal: (session: string, call: string, record?: object) => boolean } | undefined
  const disposePanels = vi.fn(async () => {})
  const publish = vi.fn((card: QuestionCard) => { visible.set(card.key, card); return () => { visible.delete(card.key) } })
  const context = {
    sessions: { list, binding: (id: string) => id === 'a' ? { session: a.value } : id === 'b' ? { session: b.value } : undefined, publishInteraction: publish },
    get: () => ({ api: {} }),
    reflect: { provide: (_name: string, value: typeof panels) => { panels = value; return disposePanels } },
  }
  return { a, b, list, visible, publish, disposePanels, context, panels: () => panels! }
}

describe('question panel reconciliation', () => {
  it('joins keyed waits and live projections, retains unknown projections and removes settled calls', async () => {
    const b = bench()
    const first = b.a.wait('first')
    b.a.state.set({ pending: [b.a.wait('legacy', false), first] })
    const stop = installQuestionCards(b.context as never)
    expect([...b.visible.values()].map(card => card.callId)).toEqual(['first'])
    expect(b.panels().reveal('a', 'missing')).toBe(false)
    expect(b.panels().reveal('a', 'first')).toBe(true)
    const retained = [...b.visible.values()][0]!
    b.a.projection.set({ active: [{ callId: 'first', questions, state: 'open' }] })
    expect([...b.visible.values()][0]).toBe(retained)
    b.b.projection.set({ active: [{ callId: 'other', questions, state: 'open' }] })
    expect(b.visible.size).toBe(2)
    b.a.projection.set({ active: [{ callId: 'first', questions, state: 'continued' }] })
    expect(retained.state).toBe('continued')
    b.a.state.set({ pending: [] })
    b.a.projection.set(undefined)
    expect(b.visible.has(retained.key)).toBe(true)
    b.a.projection.set({ active: [] })
    expect(b.visible.has(retained.key)).toBe(false)
    expect([...b.visible.values()].map(card => card.callId)).toEqual(['other'])
    await stop()
    expect(b.visible.size).toBe(0)
    expect(b.a.stopped).toHaveBeenCalledOnce()
    expect(b.b.stopped).toHaveBeenCalledOnce()
    expect(b.disposePanels).toHaveBeenCalledOnce()
  })

  it('reopens recorded answers independently and withdraws removed sessions', async () => {
    const b = bench()
    b.a.projection.set({ active: [{ callId: 'active', questions, state: 'open' }] })
    const stop = installQuestionCards(b.context as never)
    expect(b.panels().reveal('a', 'recorded', { questions, answers: [{ id: 'q', selected: ['A'] }] })).toBe(true)
    const review = [...b.visible.values()].find(card => card.callId === 'recorded')!
    expect(review.review).toEqual([{ id: 'q', selected: ['A'] }])
    b.a.projection.set({ active: [] })
    expect([...b.visible.values()]).toEqual([review])
    b.b.projection.set({ active: [{ callId: 'kept', questions, state: 'open' }] })
    b.list.set({ byId: { b: { id: 'b' } } })
    expect(b.a.stopped).toHaveBeenCalledOnce()
    expect([...b.visible.values()].map(card => card.callId)).toEqual(['kept'])
    await stop()
    b.a.projection.set({ active: [{ callId: 'late', questions, state: 'open' }] })
    expect(b.visible.size).toBe(0)
  })
})
