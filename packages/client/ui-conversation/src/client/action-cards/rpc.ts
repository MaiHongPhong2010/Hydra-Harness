/** Decode the native Action Card action response without exposing wire diagnostics. */
import type { ActionCardDecision, ActionCardId, ActionCardResult } from './types.ts'

function record(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/**
 * Validate the result and fence a settled decision to the addressed card and action.
 * @param value - decoded carrier success value.
 * @param cardId - addressed card identity.
 * @param action - admitted proposal action.
 * @returns a validated result, or undefined when confirmation is unavailable.
 */
export function actionResult(value: unknown, cardId: ActionCardId, action: string): ActionCardResult | undefined {
  if (!record(value)) return undefined
  if (value.status === 'refused') return typeof value.reason === 'string' ? { status: 'refused', reason: value.reason } : undefined
  if (value.status !== 'settled' || !record(value.decision)) return undefined
  const decision = value.decision
  if (decision.cardId !== cardId || decision.action !== action || typeof decision.phase !== 'string' || decision.phase === ''
    || (decision.data !== undefined && !record(decision.data))) return undefined
  const parsed: ActionCardDecision = { cardId, action, phase: decision.phase,
    ...(decision.data === undefined ? {} : { data: decision.data }) }
  return { status: 'settled', decision: parsed }
}
