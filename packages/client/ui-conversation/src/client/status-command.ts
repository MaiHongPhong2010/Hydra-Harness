/** Read-only session, context and exact-route account status for the slash popup. */
import type { ClientContext, SessionId } from '@hydraharness/harness-client-runtime/client'
import type { CommandRegistry, SelectOption } from '@hydraharness/harness-client-ui-input-trigger/client'
import type { ConnectionHandle, SessionModels, AuthorizationUsageView } from '@hydraharness/harness-api-remotes/client'
import type { ContextBreakdownProjection, ContextPressureProjection } from '@hydraharness/harness-token-meter/client'
import type { TranslateNS } from '@hydraharness/harness-client-ui-slots'
import { NS } from './locales.ts'

type Translate = TranslateNS<'conversation'>

/**
 * Register the local status popup in an optional commandUi injection scope.
 * @param scope - client scope with the command registry already available.
 */
export function registerStatusCommand(scope: ClientContext): void {
  const registry = scope.get('commandUi') as CommandRegistry
  const t = scope.locale.bind(NS)
  scope.effect(() => registry.register({
    name: 'status',
    description: t('status.description'),
    available: () => true,
    ui: {
      kind: 'popupSelect',
      options: ({ sessionId }, signal) => statusRows(scope, sessionId, signal, t),
      onSelect: () => {},
    },
  }), 'ui-conversation: /status contribution')
}

async function statusRows(scope: ClientContext, sessionId: SessionId, signal: AbortSignal, t: Translate): Promise<SelectOption[]> {
  const api = (scope.get('connection') as ConnectionHandle).api
  const unavailable = t('status.unavailable')
  const rows: SelectOption[] = []
  const add = (id: string, label: string, detail: string): void => { rows.push({ id, label, detail }) }
  add('session', t('status.session'), String(sessionId))
  const projections = scope.sessions.binding(sessionId)?.session.projections
  const pressure = projections?.faceOf('contextPressure').getSnapshot() as ContextPressureProjection | undefined
  const breakdown = projections?.faceOf('contextBreakdown').getSnapshot() as ContextBreakdownProjection | undefined
  const used = pressure?.projectedTokens ?? pressure?.pressureTokens
  const capacity = pressure?.contextWindow
  add('context.used', t('status.contextUsed'), used === undefined ? unavailable : `~${used}`)
  add('context.limit', t('status.contextLimit'), capacity === undefined ? unavailable : String(capacity))
  add('context.remaining', t('status.contextRemaining'), used === undefined || capacity === undefined
    ? unavailable : `~${Math.max(0, capacity - used)}`)
  add('context.sample', t('status.contextSample'), pressure?.pressureTokens === undefined ? unavailable : String(pressure.pressureTokens))
  add('context.note', t('status.contextNote'), t('status.contextExplanation'))
  if (breakdown !== undefined) {
    add('context.system', t('context.system'), `~${breakdown.systemTokens}`)
    add('context.tools', t('context.tools'), `~${breakdown.toolsTokens}`)
    add('context.messages', t('context.messages'), `~${breakdown.messageTokens}`)
  }
  let models: SessionModels | undefined
  // Persisted children have no live Agent-bound model-directory capability.
  if (scope.sessions.subagentAddress(sessionId) === undefined) {
    try {
      const response = await api.sessions.models({ sessionId })
      if (response.result.ok) models = response.result.value
    } catch {
      // Transport failure leaves session projections readable and route status unavailable.
    }
  }
  add('provider', t('status.provider'), models?.current.provider ?? unavailable)
  add('model', t('status.model'), models?.current.model ?? unavailable)
  if (models?.current.reasoningEffort !== undefined) add('reasoning', t('status.reasoning'), models.current.reasoningEffort)
  const access = models?.access
  const matched = access !== undefined && models !== undefined
    && access.provider === models.current.provider && access.model === models.current.model
  add('model.contextLimit', t('status.modelContextLimit'), matched && access.contextWindow !== undefined
    ? String(access.contextWindow) : unavailable)
  add('model.outputLimit', t('status.modelOutputLimit'), matched && access.maxOutputTokens !== undefined
    ? String(access.maxOutputTokens) : unavailable)
  if (!matched || access.mode === 'unknown') {
    add('auth', t('status.auth'), unavailable)
    add('limits', t('status.limits'), unavailable)
    return rows
  }
  add('auth', t('status.auth'), t(access.mode === 'account' ? 'status.accountAuth' : 'status.apiKeyAuth'))
  if (access.mode !== 'account' || access.authorizationKey === undefined || access.accountId === undefined) {
    add('limits', t('status.limits'), access.mode === 'api-key' ? t('status.quotaUnreported') : unavailable)
    return rows
  }
  add('account', t('status.account'), access.accountId)
  let usage: AuthorizationUsageView | undefined
  try {
    const response = await api.authorization.usage({ key: access.authorizationKey, accountId: access.accountId }, signal)
    if (response.result.ok) usage = response.result.value.usage
  } catch {
    // Provider/transport failure is represented without exposing credential-bearing diagnostics.
  }
  if (usage === undefined) add('limits', t('status.limits'), unavailable)
  else appendUsage(rows, usage, t)
  return rows
}

function appendUsage(rows: SelectOption[], usage: AuthorizationUsageView, t: Translate): void {
  if (usage.planType !== undefined) rows.push({ id: 'plan', label: t('status.plan'), detail: usage.planType })
  rows.push({ id: 'fetched', label: t('status.fetched'), detail: new Date(usage.fetchedAt * 1000).toISOString() })
  if (usage.limits.length === 0) rows.push({ id: 'limits', label: t('status.limits'), detail: t('status.unavailable') })
  usage.limits.forEach((limit, index) => {
    const details = [t('status.usedPercent', { n: limit.usedPercent })]
    if (limit.group !== undefined) details.push(limit.group)
    if (limit.window !== undefined) details.push(limit.window)
    if (limit.description !== undefined) details.push(limit.description)
    if (limit.windowMinutes !== undefined) details.push(t('status.windowMinutes', { n: limit.windowMinutes }))
    if (limit.remainingAmount !== undefined) details.push(t('status.remainingAmount', { n: limit.remainingAmount }))
    if (limit.disabled !== undefined) details.push(t(limit.disabled ? 'status.disabled' : 'status.enabled'))
    if (limit.resetsAt !== undefined) details.push(t('status.resets', { time: new Date(limit.resetsAt * 1000).toISOString() }))
    rows.push({ id: `limit.${index}`, label: limit.name, detail: details.join(' · ') })
  })
  if (usage.bankedResetCount !== undefined) rows.push({ id: 'banked', label: t('status.banked'), detail: String(usage.bankedResetCount) })
  usage.credits?.forEach((credit, index) => {
    const details: string[] = [credit.tier]
    if (credit.creditType !== undefined) details.push(credit.creditType)
    if (credit.creditAmount !== undefined) details.push(t('status.remainingAmount', { n: credit.creditAmount }))
    if (credit.minimumCreditAmountForUsage !== undefined) details.push(t('status.creditMinimum', { n: credit.minimumCreditAmountForUsage }))
    rows.push({ id: `credit.${index}`, label: t('status.credits'), detail: details.join(' · ') })
  })
}
