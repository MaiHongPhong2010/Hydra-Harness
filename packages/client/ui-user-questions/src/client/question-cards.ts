/** Reconcile tool-call-keyed question panels with Host projections and mux waits. */
import type { ConnectionHandle } from '@hydraharness/harness-client-connection/client'
import type { ClientContext, SessionId } from '@hydraharness/harness-client-runtime/client'
import type { UserQuestionPanels, UserQuestionProjection } from '@hydraharness/harness-client-ui-tool/client'
import type { QuestionWait } from './contract/slots.ts'
import { QuestionCard } from './question-card.ts'

/**
 * Install persistent panels and their transcript navigation for this plugin lifetime.
 * @param ctx - root client context owning the subscriptions and publications.
 * @returns subscription, claim, and panel cleanup.
 */
export function installQuestionCards(ctx: ClientContext): () => Promise<void> {
  const sessions = ctx.sessions
  const connection = ctx.get('connection') as ConnectionHandle
  const cards = new Map<string, QuestionCard>()
  const subscriptions = new Map<SessionId, () => void>()
  const keyOf = (sessionId: SessionId, callId: string): string => `${sessionId}:${callId}`
  const ensure = (sessionId: SessionId, callId: string, questions: QuestionWait['payload']['questions']): QuestionCard => {
    const key = keyOf(sessionId, callId)
    let card = cards.get(key)
    if (card === undefined) {
      card = new QuestionCard(sessionId, callId as QuestionCard['callId'], questions, connection.api,
        interaction => sessions.publishInteraction(interaction))
      cards.set(key, card)
    }
    return card
  }
  const panels: UserQuestionPanels = {
    reveal(sessionId, callId, record) {
      const card = record === undefined ? cards.get(keyOf(sessionId, callId))
        : ensure(sessionId, callId, record.questions)
      if (card === undefined) return false
      if (record !== undefined) { card.review = record.answers; card.attach(undefined) }
      card.reveal()
      return true
    },
  }
  const disposePanels = ctx.reflect.provide('userQuestionPanels', panels)
  const reconcile = (): void => {
    const rows = sessions.list.getSnapshot().byId
    for (const [sessionId, stop] of subscriptions) {
      if (rows[sessionId] !== undefined) continue
      stop()
      subscriptions.delete(sessionId)
      for (const [key, card] of cards) if (card.sessionId === sessionId) { card.hide(); cards.delete(key) }
    }
    for (const row of Object.values(rows)) {
      const binding = sessions.binding(row.id)
      if (binding === undefined) continue
      const session = binding.session
      if (!subscriptions.has(row.id)) {
        const stopSession = session.subscribe(reconcile)
        const stopProjection = session.projections.faceOf('userQuestions').subscribe(reconcile)
        subscriptions.set(row.id, () => { stopSession(); stopProjection() })
      }
      const projected = session.projections.faceOf('userQuestions').getSnapshot() as UserQuestionProjection | undefined
      const waits = session.getSnapshot().pending.filter((wait): wait is QuestionWait => wait.kind === 'question')
      const foreground = new Map(waits.flatMap(wait => wait.payload.wait === undefined ? [] : [[wait.payload.wait.callId, wait] as const]))
      for (const [callId, wait] of foreground) {
        const key = keyOf(row.id, callId)
        const existed = cards.has(key)
        const card = ensure(row.id, callId, wait.payload.questions)
        card.attach(wait)
        if (!existed) card.reveal()
      }
      for (const active of projected?.active ?? []) {
        const key = keyOf(row.id, active.callId)
        const existed = cards.has(key)
        const card = ensure(row.id, active.callId, active.questions)
        if (card.state !== active.state) { card.state = active.state; card.refresh() }
        card.attach(foreground.get(active.callId))
        if (!existed) card.reveal()
      }
      for (const [key, card] of cards) {
        if (card.sessionId !== row.id || card.review !== undefined) continue
        if (foreground.has(card.callId)) continue
        card.attach(undefined)
        if (projected === undefined || projected.active.some(active => active.callId === card.callId)) continue
        card.hide()
        cards.delete(key)
      }
    }
  }
  const stopList = sessions.list.subscribe(reconcile)
  reconcile()
  return async () => {
    stopList()
    for (const stop of subscriptions.values()) stop()
    for (const card of cards.values()) card.hide()
    cards.clear()
    await disposePanels()
  }
}
