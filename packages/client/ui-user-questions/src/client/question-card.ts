/** Persistent question panel state, foreground claims, and continued-answer routing. */
import type { IApiClient, SessionId } from '@hydraharness/harness-api-remotes/client'
import type { PendingInteraction } from '@hydraharness/harness-client-runtime/client'
import type { UserQuestionRecord } from '@hydraharness/harness-client-ui-tool/client'
import type { QuestionAnswer, QuestionWait } from './contract/slots.ts'

type CallId = NonNullable<QuestionWait['payload']['wait']>['callId']

/** An editable answer retained while its question panel is hidden. */
export interface QuestionDraft { selected: string[]; custom: string; skipped: boolean }

declare module '@hydraharness/harness-client-runtime/client' {
  interface PendingInteractionMap {
    /** Tool-call-keyed question panels outlive individual foreground RPC waits. */
    'user-question': QuestionCard
  }
}

/** A call-keyed panel whose publication and claim have the same visible lifetime. */
export class QuestionCard {
  /** Pending interaction type for the composer. */
  readonly kind = 'user-question'
  /** Stable across foreground waits for the same session and tool call. */
  readonly key: string
  /** Questions displayed even after the agent resumes. */
  readonly payload: Pick<QuestionWait['payload'], 'questions'>
  /** Edits retained when the user hides the panel. */
  drafts: QuestionDraft[] | undefined
  /** Recorded answers for a read-only review. */
  review: UserQuestionRecord['answers'] | undefined
  /** Whether the agent has resumed while the questions remain available. */
  state: 'open' | 'continued' = 'open'
  /** Wall-clock expiry in milliseconds while the countdown runs. */
  deadline: number | undefined
  /** Countdown budget at the latest claim or pause. */
  remainingMs: number | undefined
  /** Failure to claim the panel or continue the agent. */
  error: string | undefined
  private foreground: QuestionWait | undefined
  private withdraw: (() => void) | undefined
  private claim: AbortController | undefined
  private timer: ReturnType<typeof setInterval> | undefined
  private held = false
  private focused = false
  private engaged = false
  private continuing = false

  /**
   * @param sessionId - owning conversation.
   * @param callId - durable tool call.
   * @param questions - model-authored questions.
   * @param api - optional native question transport.
   * @param publish - runtime composer publication.
   */
  constructor(
    readonly sessionId: SessionId, readonly callId: CallId,
    questions: QuestionWait['payload']['questions'],
    private readonly api: IApiClient,
    private readonly publish: (interaction: PendingInteraction) => () => void,
  ) {
    this.key = `user-question:${sessionId}:${callId}`
    this.payload = { questions }
  }

  /**
   * Install the current foreground wait without renewing an existing claim.
   * @param wait - live mux carrier, absent after foreground settlement.
   */
  attach(wait: QuestionWait | undefined): void {
    if (this.foreground === wait) return
    this.release()
    this.foreground = wait
    this.continuing = false
    if (this.withdraw !== undefined) this.openClaim()
  }

  /** Publish this card, preserving drafts on close/reopen. */
  reveal(): void {
    this.withdraw?.()
    this.withdraw = this.publish(this)
    this.openClaim()
  }

  /** Return the composer and release this panel's foreground claim. */
  hide(): void {
    this.withdraw?.()
    this.withdraw = undefined
    this.release()
  }

  /** Republish an observable card change without changing its stable identity. */
  refresh(): void {
    if (this.withdraw === undefined) return
    this.withdraw()
    this.withdraw = this.publish(this)
  }

  private release(): void {
    this.claim?.abort()
    this.claim = undefined
    clearInterval(this.timer)
    this.timer = undefined
    this.deadline = undefined
  }

  private openClaim(): void {
    if (this.review !== undefined || this.claim !== undefined || this.foreground?.payload.wait?.timed !== true || this.state !== 'open') return
    const transport = this.api.userQuestions
    if (transport === undefined) { this.error = 'Timed questions are unavailable on this connection.'; this.refresh(); return }
    const claim = new AbortController()
    this.claim = claim
    void (async () => {
      try {
        for await (const frame of transport.attachWait({ sessionId: this.sessionId, callId: this.callId }, claim.signal)) {
          if (claim.signal.aborted || this.claim !== claim) break
          this.remainingMs = frame.remainingMs
          if (!this.held && !this.engaged && !this.focused) this.deadline = Date.now() + frame.remainingMs
          this.refresh()
          this.timer = setInterval(() => {
            if (this.deadline !== undefined && Date.now() >= this.deadline) {
              void this.continue().catch((error: unknown) => { this.error = String(error); this.refresh() })
            } else this.refresh()
          }, 1000)
        }
      } catch (error) {
        if (!claim.signal.aborted && this.claim === claim) {
          this.error = error instanceof Error ? error.message : String(error)
          this.refresh()
        }
      }
    })()
  }

  /** Pause the pristine countdown while focus remains in the panel. */
  focus(): void {
    if (this.focused || this.held || this.engaged) return
    this.focused = true
    if (this.deadline !== undefined) this.remainingMs = Math.max(0, this.deadline - Date.now())
    this.deadline = undefined
    this.refresh()
  }

  /** Resume an unedited, unheld countdown after focus leaves the panel. */
  blur(): void {
    if (!this.focused) return
    this.focused = false
    if (!this.held && !this.engaged && this.remainingMs !== undefined) this.deadline = Date.now() + this.remainingMs
    this.refresh()
  }

  /** Preserve an edited answer without a foreground countdown. */
  engage(): void { this.engaged = true; this.deadline = undefined; this.refresh() }

  /** Keep this foreground question waiting until an explicit decision. */
  takeTime(): void { this.held = true; this.deadline = undefined; this.refresh() }

  /** Whether the live foreground request has a timed wait. */
  get timed(): boolean { return this.foreground?.payload.wait?.timed === true && this.state === 'open' }

  /**
   * Submit to the live carrier or the Host's continued-answer admission route.
   * @param answer - complete structured answer batch.
   */
  async answer(answer: QuestionAnswer): Promise<void> {
    if (this.review !== undefined) throw new Error('This question already has a recorded answer.')
    if (this.state === 'continued' || this.foreground === undefined) {
      const transport = this.api.userQuestions
      if (transport === undefined) throw new Error('Question replies are unavailable on this connection.')
      const response = await transport.answer({ sessionId: this.sessionId, callId: this.callId, answer })
      if (!response.result.ok) throw new Error(response.result.error.message)
      if (!response.result.value.accepted) throw new Error('This question is no longer answerable.')
      return
    }
    const wait = this.foreground
    const receipt = await wait.respond({ ok: true, value: { sessionId: this.sessionId, answer } })
    if (!receipt.accepted) throw new Error(`question response rejected: ${receipt.reason}`)
  }

  /**
   * Continue the agent with the same question still available for a later answer.
   * @param hide - withdraw the panel after the Host accepts continuation.
   */
  async continue(hide = false): Promise<void> {
    if (this.continuing || !this.timed) return
    const wait = this.foreground
    if (wait === undefined) return
    this.continuing = true
    clearInterval(this.timer)
    this.timer = undefined
    this.deadline = undefined
    try {
      const receipt = await wait.respond({ ok: false, error: { code: 'ASK_TIMED_OUT', message: 'the foreground question wait ended', details: {} } })
      if (!receipt.accepted) throw new Error(`question continuation rejected: ${receipt.reason}`)
      if (hide) this.hide()
    } catch (error) { this.continuing = false; throw error }
  }
}
