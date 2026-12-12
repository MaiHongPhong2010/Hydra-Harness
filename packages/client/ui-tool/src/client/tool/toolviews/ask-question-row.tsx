// ask_user_question toolview: question-flavored summary row replacing the
// generic "Tool call" card, registered into the keyed
// 'tool.call.toolview' hole like todo-row. The row composes ToolRow
// (chrome, running sweep, whole-row expand) and swaps in the interaction
// outcome — `waiting` while pending, answered-count once settled, `cancelled`
// when the user dismissed the whole set — because the questions themselves
// render in the composer takeover.

import { IconQuestionOutline14 } from '@hydraharness/harness-client-ui-primitives'
import type { Context } from '@hydraharness/cordis'
import type { InjectFace, PropsLocale } from '@hydraharness/harness-client-ui-slots'
import type { UserQuestionPanels, UserQuestionRecord } from '../../user-questions.ts'
import type { ToolCallViewProps } from '../../contract/slots.ts'
import { toolRowModel } from '../models/tool-call-model.ts'
import { ToolRow } from '../components/ToolRow.tsx'
import { CONVERSATION_NS as NS } from '../../locale.ts'

/** One parsed answer entry, shape-checked (result JSON crosses the wire). */
interface AnswerEntry { selected?: unknown; custom?: unknown }

function isAnswer(value: unknown): value is AnswerEntry {
  return typeof value === 'object' && value !== null
}

/** Answered-count summary from the result JSON (a skipped question has
 *  empty `selected` and no `custom`); null when answer fields are invalid. */
function answeredSummary(text: string, t: AskQuestionRowProps['t']): string | null {
  let parsed: unknown
  try {
    parsed = JSON.parse(text)
  } catch {
    return null
  }
  if (typeof parsed !== 'object' || parsed === null) return null
  const answers = (parsed as { answers?: unknown }).answers
  if (!Array.isArray(answers) || !answers.every(isAnswer)) return null
  const answered = answers.filter(a =>
    (Array.isArray(a.selected) && a.selected.length > 0)
    || (typeof a.custom === 'string' && a.custom !== '')).length
  return t('ask.answered', { answered, total: answers.length })
}

/** Read model-authored question fields from durable tool arguments. */
function recordedQuestions(raw: string | undefined): UserQuestionRecord['questions'] | undefined {
  if (raw === undefined) return undefined
  let value: unknown
  try { value = JSON.parse(raw) } catch { return undefined } // An incomplete call has no reviewable question set.
  if (typeof value !== 'object' || value === null || !('questions' in value) || !Array.isArray(value.questions)) return undefined
  const questions: UserQuestionRecord['questions'] = []
  const entries: unknown[] = value.questions
  for (const item of entries) {
    if (typeof item !== 'object' || item === null || !('id' in item) || !('question' in item) || typeof item.id !== 'string' || typeof item.question !== 'string') return undefined
    questions.push({ id: item.id, question: item.question,
      ...('header' in item && typeof item.header === 'string' ? { header: item.header } : {}),
      ...('detail' in item && typeof item.detail === 'string' ? { detail: item.detail } : {}),
    })
  }
  return questions
}

/** Full row props: the toolview runtime share plus the standard locale seat. */
type AskQuestionRowProps = ToolCallViewProps & PropsLocale<'conversation'> & InjectFace<{ revealQuestion?: UserQuestionPanels['reveal'] | undefined }>

/** One-line question-interaction row (the whole row toggles the call's
 *  Input/Output sections, ToolRow's unified expand). */
export function AskQuestionRow({ toolName, block, inspect, t, callId, sessionId, useProjection, revealQuestion }: AskQuestionRowProps) {
  const model = toolRowModel(toolName, block)
  const projection = useProjection('userQuestions')
  const active = projection?.active.find(row => row.callId === callId)
  const settled = projection?.settled.find(row => row.callId === callId)
  const questions = recordedQuestions('kind' in block ? block.call?.argsRaw : block.argsRaw)
  const record = settled === undefined || questions === undefined ? undefined : { questions, answers: settled.answers }
  // Composer verdicts settle the call as specific UserQuestionErrors
  // (apiproxy ask_user_question handler): 'ASK_CANCELLED' is the user's own
  // dismissal of the set, 'ASK_ABORTED' is a turn interrupt landing while the
  // question was pending. Both name their verdict instead of the generic
  // failed shape, and the abort keeps the shared stopped (amber) semantics of
  // any other interrupted tool call.
  const code = 'kind' in block ? block.error?.code : undefined
  let summary = model.summary
  let state = model.state
  if (settled !== undefined) {
    summary = answeredSummary(JSON.stringify({ answers: settled.answers }), t) ?? model.summary
    state = 'ok'
  } else if (active !== undefined) {
    summary = t('ask.waiting')
    state = 'ok'
  } else if (code === 'ASK_CANCELLED') {
    summary = t('ask.cancelled')
  } else if (code === 'ASK_ABORTED') {
    summary = t('ask.interrupted')
    state = 'stopped'
  } else if (model.state === 'running') {
    summary = t('ask.waiting')
  } else if ('kind' in block && model.state === 'ok') {
    const text = block.content.filter(b => b.type === 'text').map(b => b.text).join('')
    summary = answeredSummary(text, t) ?? model.summary
  }
  return (
    <ToolRow
      t={t}
      variant={model.variant}
      toolName={toolName}
      icon={<IconQuestionOutline14 />}
      title={t('ask.rowTitle')}
      summary={summary}
      body={model.body}
      output={model.output}
      state={state}
      inspect={inspect}
      onActivate={revealQuestion === undefined || (active === undefined && record === undefined) ? undefined
        : () => revealQuestion(sessionId, callId, record)}
    />
  )
}

/**
 * The ask-question row as a plain registrant plugin following the chat
 * toolview declaration across independent activation and reload lifetimes.
 */
export const askQuestionToolview = {
  name: 'ask-question-toolview',
  inject: ['slots'],
  /**
   * Register the ask-question row into the Tool-owned keyed view slot.
   * @param ctx - registrant context (disposal rides ctx.effect inside slots.register).
   */
  apply(ctx: Context): void {
    const revealQuestion: UserQuestionPanels['reveal'] = (sessionId, callId, record) => ctx.get('userQuestionPanels')?.reveal(sessionId, callId, record) ?? false
    ctx.slots.inject('tool.call.toolview', () => ctx.slots.register({
      name: 'tool.call.toolview', key: 'ask_user_question', locale: NS,
      inject: () => ({ revealQuestion }),
    }, AskQuestionRow))
  },
}
