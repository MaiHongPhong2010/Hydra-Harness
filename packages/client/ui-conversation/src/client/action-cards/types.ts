/** Native Action Card proposals, recorded decisions, and kind-owned controls. */
import type { Branded } from '@hydraharness/harness-brand'
import type { TurnTailOwnerProps } from '../contract/slots.ts'
import type {} from '@hydraharness/harness-session-projection/types'

/** Identity of one admitted card within its session. */
export type ActionCardId = Branded<'ActionCardId'>
/** JSON-decoded kind fields; each kind validates the fields it consumes. */
export type ActionCardFields = Readonly<Record<string, unknown>>
/** One Host-admitted proposal from an assistant answer. */
export interface ActionCardProposal {
  readonly cardId: ActionCardId
  readonly turn: number
  readonly action: string
  readonly title: string
  readonly brief: string
  readonly details: ActionCardFields
}
/** Latest durable decision for an admitted card. */
export interface ActionCardDecision {
  readonly cardId: ActionCardId
  readonly action: string
  readonly phase: string
  readonly data?: ActionCardFields | undefined
}
/** Authoritative session projection; an absent key means the feature is not composed. */
export interface ActionCardView {
  readonly proposals: Readonly<Record<string, ActionCardProposal>>
  readonly decisions: Readonly<Record<string, ActionCardDecision>>
}
/** Native action outcome; a refusal records no new decision. */
export type ActionCardResult =
  | { readonly status: 'settled'; readonly decision: ActionCardDecision }
  | { readonly status: 'refused'; readonly reason: string }
/** Localized controls shared by the fallback and bodies that reject their details. */
export interface ActionCardFallbackLabels {
  readonly dismiss: string
  readonly dismissed: string
  readonly unavailable: string
  readonly transport: string
}
/** Kind-owned controls rendered below the frame's title and folded brief. */
export interface ActionCardBodyOwnerProps {
  readonly proposal: ActionCardProposal
  readonly decision: ActionCardDecision | undefined
  readonly fallbackLabels: ActionCardFallbackLabels
  /**
   * Perform one explicit action for this card; never submits a model prompt.
   * @param verb - dismiss or a kind-owned verb.
   * @param payload - fields validated by the Host kind handler.
   * @returns validated Host outcome, or undefined when confirmation is unavailable.
   */
  readonly act: (verb: string, payload?: ActionCardFields) => Promise<ActionCardResult | undefined>
}

declare module '@hydraharness/harness-session-projection/types' {
  interface SessionProjectionMap {
    /** Host-admitted Action Card proposals and latest durable decisions. */
    actionCards: ActionCardView
  }
}
declare module '@hydraharness/harness-client-ui-slots' {
  interface SlotMap {
    /** Independent completed-answer cards; coexists with deliverables and assistant actions. */
    'conversation.chat.actionCards': { kind: 'single'; scope: 'session'; owner: TurnTailOwnerProps }
    /** Controls for an action kind; the frame supplies a dismiss-only fallback for unknown kinds. */
    'conversation.chat.actionCards.body': { kind: 'keyed'; scope: 'session'; owner: ActionCardBodyOwnerProps }
  }
}

/** Session-bound card action injected by the frame owner. */
export interface ActionCardTailInjected {
  /**
   * Perform one explicit action on the addressed session and card.
   * @param cardId - admitted card identity.
   * @param action - proposal kind used to validate a returned decision.
   * @param verb - dismiss or a kind-owned action.
   * @param payload - kind-owned action fields.
   * @returns the validated Host outcome, or undefined on transport/protocol failure.
   */
  act: (cardId: ActionCardId, action: string, verb: string, payload?: ActionCardFields) => Promise<ActionCardResult | undefined>
}
