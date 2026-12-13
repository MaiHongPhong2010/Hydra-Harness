import { describe, expect, it, vi } from 'vitest'
import { makeTranslate } from '@hydraharness/harness-client-test-runtime'
import type { ClientContext, SessionId } from '@hydraharness/harness-client-runtime/client'
import type { CommandContribution, SelectOption } from '@hydraharness/harness-client-ui-input-trigger/client'
import { registerStatusCommand } from '../src/client/status-command.ts'
import { en } from '../src/client/locales.ts'

const sessionId = 'current-session' as SessionId
const signal = new AbortController().signal
const ok = (value: unknown) => ({ result: { ok: true, value } })
const failure = { result: { ok: false, error: { code: 'AUTH', message: 'secret-provider-diagnostic' } } }
type Response = ReturnType<typeof ok> | typeof failure
const current = { provider: 'selected-provider', model: 'same-name', reasoningEffort: 'high' }
const account = { ...current, mode: 'account', authorizationKey: 'account-provider/default', accountId: 'selected-account' }

function harness(values: Record<string, unknown> = {}, bound = true, child = false) {
  let contribution: CommandContribution | undefined
  const dispose = vi.fn()
  const models = vi.fn(async (): Promise<Response> => ok({ current, groups: [], failures: [] }))
  const usage = vi.fn(async (): Promise<Response> => ok({}))
  const api = { sessions: { models }, authorization: { usage } }
  const scope = {
    get: vi.fn((key: string) => key === 'connection' ? { api }
      : { register: (value: CommandContribution) => { contribution = value; return dispose } }),
    locale: { bind: vi.fn(() => makeTranslate(en)) },
    effect: vi.fn((factory: () => () => void) => factory()),
    sessions: {
      binding: vi.fn(() => bound
        ? { session: { projections: { faceOf: (key: string) => ({ getSnapshot: () => values[key] }) } } } : undefined),
      subagentAddress: vi.fn(() => child ? { parentId: 'parent', childId: sessionId } : undefined),
    },
  }
  registerStatusCommand(scope as unknown as ClientContext)
  if (contribution?.ui.kind !== 'popupSelect') throw new Error('status popup was not registered')
  const ui = contribution.ui
  return {
    scope, models, usage, dispose, command: { ...contribution, ui },
    rows: () => ui.options({ sessionId }, signal),
    access: (access: unknown) => models.mockResolvedValue(ok({ current, groups: [], failures: [], access })),
  }
}

const details = (rows: readonly SelectOption[]) => Object.fromEntries(rows.map(row => [row.id, row.detail]))

describe('/status', () => {
  it('registers one local read-only command and preserves the captured session identity', async () => {
    const h = harness({
      contextPressure: { pressureTokens: 400, projectedTokens: 200, contextWindow: 1000 },
      contextBreakdown: { systemTokens: 10, toolsTokens: 20, messageTokens: 30 },
    })
    expect(h.scope.get).toHaveBeenCalledWith('commandUi')
    expect(h.command.name).toBe('status')
    expect(h.command.description).toBe(en['status.description'])
    expect(h.command.available({ sessionId })).toBe(true)
    expect(details(await h.rows())).toMatchObject({
      session: sessionId, provider: 'selected-provider', model: 'same-name', reasoning: 'high',
      'context.used': '~200', 'context.limit': '1000', 'context.remaining': '~800', 'context.sample': '400',
      'context.system': '~10', 'context.tools': '~20', 'context.messages': '~30',
      'context.note': en['status.contextExplanation'], auth: 'Unavailable', limits: 'Unavailable',
    })
    expect(h.models).toHaveBeenCalledWith({ sessionId })
    expect(h.command.ui.onSelect({ id: 'session', label: 'Session' }, { sessionId })).toBeUndefined()
    expect(h.usage).not.toHaveBeenCalled()
    const effectResult = h.scope.effect.mock.results[0]?.value as () => void
    effectResult()
    expect(h.dispose).toHaveBeenCalledOnce()
  })

  it('shows unknown context without a session binding and avoids activating persisted children', async () => {
    const h = harness({}, false, true)
    const rows = details(await h.rows())
    expect(rows).toMatchObject({
      session: sessionId, provider: 'Unavailable', model: 'Unavailable', auth: 'Unavailable', limits: 'Unavailable',
      'context.used': 'Unavailable', 'context.limit': 'Unavailable', 'context.remaining': 'Unavailable', 'context.sample': 'Unavailable',
    })
    expect(rows).not.toHaveProperty('reasoning')
    expect(h.models).not.toHaveBeenCalled()
  })

  it.each([
    [{ pressureTokens: 0 }, '~0', 'Unavailable'],
    [{ contextWindow: 50 }, 'Unavailable', 'Unavailable'],
    [{ pressureTokens: 80, contextWindow: 50 }, '~80', '~0'],
  ])('keeps missing fields unknown and bounds remaining context for %j', async (pressure, used, remaining) => {
    const h = harness({ contextPressure: pressure })
    expect(details(await h.rows())).toMatchObject({ 'context.used': used, 'context.remaining': remaining })
  })

  it.each(['reject', 'business'] as const)('keeps context when model lookup fails through %s', async (kind) => {
    const h = harness({ contextPressure: { pressureTokens: 40, contextWindow: 100 } })
    if (kind === 'reject') h.models.mockRejectedValue(new Error('secret-provider-diagnostic'))
    else h.models.mockResolvedValue(failure)
    const rows = await h.rows()
    expect(details(rows)).toMatchObject({ 'context.used': '~40', model: 'Unavailable' })
    expect(JSON.stringify(rows)).not.toContain('secret-provider-diagnostic')
  })

  it.each([
    { ...account, provider: 'another-provider' },
    { ...account, model: 'another-model' },
    { ...account, mode: 'unknown' },
  ])('rejects unrelated or unknown access metadata %j', async (access) => {
    const h = harness()
    h.access(access)
    expect(details(await h.rows())).toMatchObject({ auth: 'Unavailable', limits: 'Unavailable' })
    expect(h.usage).not.toHaveBeenCalled()
  })

  it.each([
    [{ ...account, mode: 'api-key' }, 'API key', 'Not reported by the provider'],
    [{ ...account, authorizationKey: undefined }, 'Connected account', 'Unavailable'],
    [{ ...account, accountId: undefined }, 'Connected account', 'Unavailable'],
  ])('never requests account quotas for API keys or incomplete current account metadata', async (access, auth, limits) => {
    const h = harness()
    h.access(access)
    expect(details(await h.rows())).toMatchObject({ auth, limits })
    expect(h.usage).not.toHaveBeenCalled()
  })

  it('distinguishes current API model capabilities from the recorded context after switching models', async () => {
    const h = harness({ contextPressure: { pressureTokens: 400, contextWindow: 1000 } })
    h.access({ ...account, mode: 'api-key', contextWindow: 2000, maxOutputTokens: 500 })
    expect(details(await h.rows())).toMatchObject({
      'model.contextLimit': '2000', 'model.outputLimit': '500', 'context.limit': '1000', 'context.remaining': '~600',
      auth: 'API key', limits: 'Not reported by the provider',
    })
    expect(h.usage).not.toHaveBeenCalled()
  })

  it.each(['unsupported', 'business', 'reject'] as const)('reports unavailable usage for %s without provider diagnostics', async (kind) => {
    const h = harness()
    h.access(account)
    if (kind === 'business') h.usage.mockResolvedValue(failure)
    if (kind === 'reject') h.usage.mockRejectedValue(new Error('secret-provider-diagnostic'))
    const rows = await h.rows()
    expect(h.usage).toHaveBeenCalledWith({ key: account.authorizationKey, accountId: account.accountId }, signal)
    expect(details(rows)).toMatchObject({ auth: 'Connected account', account: 'selected-account', limits: 'Unavailable' })
    expect(JSON.stringify(rows)).not.toContain('secret-provider-diagnostic')
  })

  it('renders only provider-reported windows, reset times and credits for the current account', async () => {
    const h = harness()
    h.access(account)
    h.usage.mockResolvedValue(ok({ usage: {
      planType: 'Pro', fetchedAt: 1, bankedResetCount: 0,
      limits: [
        { name: 'Current model', usedPercent: 25, group: 'model-family', window: 'day', description: 'Provider window',
          windowMinutes: 1440, remainingAmount: 75, disabled: false, resetsAt: 60 },
        { name: 'Disabled model', usedPercent: 100, disabled: true },
        { name: 'Minimal window', usedPercent: 0 },
      ],
      credits: [
        { tier: 'current', creditType: 'AI', creditAmount: 0, minimumCreditAmountForUsage: 2 },
        { tier: 'paid' },
      ],
    } }))
    expect(details(await h.rows())).toMatchObject({
      plan: 'Pro', fetched: '1970-01-01T00:00:01.000Z', banked: '0',
      'limit.0': '25% used · model-family · day · Provider window · 1440 minute window · 75 remaining · Enabled · Resets at 1970-01-01T00:01:00.000Z',
      'limit.1': '100% used · Disabled', 'limit.2': '0% used',
      'credit.0': 'current · AI · 0 remaining · Minimum for credit usage: 2', 'credit.1': 'paid',
    })
  })

  it('does not invent limits for a successful report with no provider windows', async () => {
    const h = harness()
    h.access(account)
    h.usage.mockResolvedValue(ok({ usage: { fetchedAt: 0, limits: [] } }))
    expect(details(await h.rows())).toMatchObject({ fetched: '1970-01-01T00:00:00.000Z', limits: 'Unavailable' })
  })
})
