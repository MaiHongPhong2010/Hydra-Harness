/** Question records shared by the transcript row and its composer panel. */
import type { SessionId, MuxFrame, QuestionResponsePayload } from '@hydraharness/harness-api-remotes/client'

type CallId = NonNullable<Extract<MuxFrame, { type: 'question/requested' }>['wait']>['callId']

/** Questions and accepted answers belonging to one tool call. */
export interface UserQuestionRecord {
  questions: Extract<MuxFrame, { type: 'question/requested' }>['questions']
  answers: QuestionResponsePayload['answer']['answers']
}

/** Host-computed question state; active calls remain answerable after continuation. */
export interface UserQuestionProjection {
  active: { callId: CallId; questions: Extract<MuxFrame, { type: 'question/requested' }>['questions']; state: 'open' | 'continued' }[]
  settled: { callId: CallId; answers: QuestionResponsePayload['answer']['answers'] }[]
}

/** Composer navigation owned by the question feature. */
export interface UserQuestionPanels {
  /**
   * Reveal an answerable card, or a read-only recorded answer.
   * @param sessionId - owning conversation.
   * @param callId - transcript tool-call identity.
   * @param record - settled questions and answers, when available.
   * @returns whether a panel was available.
   */
  reveal(sessionId: SessionId, callId: string, record?: UserQuestionRecord): boolean
}

declare module '@hydraharness/cordis' {
  interface Context {
    userQuestionPanels: UserQuestionPanels
  }
}

declare module '@hydraharness/harness-session-projection/types' {
  interface SessionProjectionMap {
    /** Answerable and settled ask_user_question calls. */
    userQuestions: UserQuestionProjection
  }
}
