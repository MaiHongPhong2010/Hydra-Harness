/** Human-readable projection of the durable late-answer message. */
import type {} from '@hydraharness/harness-user-questions/types'
import type { ConversationNodeDefinition, ChatConversationViewNode } from '@hydraharness/harness-client-runtime/client'
import { isAppendSurfaceEvent } from '@hydraharness/harness-client-runtime/client'
import type { PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import { MarkdownText } from '@hydraharness/harness-client-ui-primitives'
import css from './QuestionComposer.module.css'

interface QuestionReplyData {
  seq: number
  callId: string
  questions: { id: string; question: string }[]
  answers: { id: string; selected: string[]; custom?: string }[]
  text: string
}

declare module '@hydraharness/harness-client-ui-conversation/client' {
  interface ChatNodeDataMap {
    /** Accepted late answers retain their durable source and call attribution. */
    'question-reply': QuestionReplyData
  }
}

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/**
 * Parse only human answer fields; malformed recorded payloads retain their text.
 * @param text - recorded model-facing reply JSON.
 * @returns safely displayable questions and answers.
 */
export function replyPairsOf(text: string): Pick<QuestionReplyData, 'questions' | 'answers'> {
  let value: unknown
  try { value = JSON.parse(text) } catch { return { questions: [], answers: [] } } // Unknown payloads keep their original text.
  if (!record(value)) return { questions: [], answers: [] }
  const questions = (Array.isArray(value.questions) ? value.questions : []).flatMap((item: unknown) =>
    record(item) && typeof item.id === 'string' && typeof item.question === 'string'
      ? [{ id: item.id, question: item.question }] : [])
  const answers = (Array.isArray(value.answers) ? value.answers : []).flatMap((item: unknown) =>
    record(item) && typeof item.id === 'string' && Array.isArray(item.selected) && item.selected.every((label: unknown) => typeof label === 'string')
      ? [{ id: item.id, selected: item.selected, ...(typeof item.custom === 'string' ? { custom: item.custom } : {}) }] : [])
  return { questions, answers }
}

/** Durable question replies use a feature-owned human presentation on Chat. */
export const questionReplyDefinition: ConversationNodeDefinition<QuestionReplyData> = {
  kind: 'user-question-reply',
  target: 'chat',
  match: event => event.type === 'user/message' && isAppendSurfaceEvent(event) && event.data.source.kind === 'user-question-reply'
    ? { id: String(event.data.id), role: 'start' } : null,
  start: (_context, match) => {
    if (match.event.type !== 'user/message' || match.event.data.source.kind !== 'user-question-reply') throw new Error('question reply requires user/message')
    const event = match.event
    const source = event.data.source
    if (source.kind !== 'user-question-reply') throw new Error('question reply requires its recorded source')
    const text = event.data.content.filter(part => part.type === 'text').map(part => part.text).join('\n')
    return { seq: event.seq, callId: String(source.callId), text, ...replyPairsOf(text) }
  },
  update: context => context.state,
  buildViewNode: (context): ChatConversationViewNode | null => context.state === undefined ? null : {
    key: context.key, id: context.id, kind: 'question-reply', target: 'chat',
    anchorSeq: context.state.seq, location: context.start?.location ?? { kind: 'unresolved' },
    visibility: 'visible', data: context.state,
  },
}

/** Display accepted answers without presenting the technical reply JSON. */
export function QuestionReplyView({ node, t }: PropsRuntime<'conversation.chat.node', 'question-reply'> & PropsLocale<'question'>) {
  const data = node.data
  return <section className={css.card} aria-label={t('review.title')} data-question-reply={data.callId}>
    <header className={css.header}><h3 className={css.title}>{t('review.title')}</h3></header>
    <div className={`${css.body} ${css.recordBody}`}>
      {data.questions.length === 0 ? <MarkdownText text={data.text} /> : data.questions.map((question) => {
        const answer = data.answers.find(item => item.id === question.id)
        const values = [...(answer?.selected ?? []), ...(answer?.custom === undefined ? [] : [answer.custom])]
        return <div key={question.id}><h4>{question.question}</h4>
          {values.length === 0 ? <p>{t('review.skipped')}</p> : values.map((text, index) => <MarkdownText key={index} text={text} />)}
        </div>
      })}
    </div>
  </section>
}
