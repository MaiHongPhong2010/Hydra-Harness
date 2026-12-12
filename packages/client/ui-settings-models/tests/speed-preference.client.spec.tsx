// @vitest-environment jsdom
/** Processing-tier feedback follows the receiving session's actual request route. */
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { createSnapshotStore, type SettingsScopeSnapshot } from '@hydraharness/harness-client-runtime/client'
import { bindSnapshotSelector, makeTranslate } from '@hydraharness/harness-client-test-runtime'
import { SpeedPreferenceRow } from '../src/client/SpeedPreferenceRow.tsx'
import { en } from '../src/client/locales.ts'

afterEach(cleanup)
const ok = <T,>(value: T) => ({ result: { ok: true, value } })
const scope = <T,>(value: T): SettingsScopeSnapshot<T> => ({
  status: 'ready', value, revision: 0, writable: true, base: undefined, user: undefined, mode: 'host',
})
const catalog = [{ id: 'other', name: 'Other', models: [] }, { id: 'provider', name: 'Provider', models: [
  { id: 'standard', name: 'Standard' }, { id: 'fast', name: 'Fast', serviceTiers: ['standard', 'priority'] },
] }]

function owner(session = true) {
  const speed = createSnapshotStore(scope<{ tier: 'standard' | 'priority' }>({ tier: 'standard' }))
  const model = createSnapshotStore(scope({ provider: 'provider', model: 'standard' }))
  const models = vi.fn().mockResolvedValue(ok({ groups: catalog }))
  const history = vi.fn().mockResolvedValue(ok({ events: [] }))
  const save = vi.fn(async (tier: string) => { speed.update((state) => { state.value = { tier: tier as 'standard' | 'priority' } }) })
  const unused = (() => { throw new Error('unused') }) as never
  const props = { useSessions: unused, useWorkspaces: unused, useResource: unused,
    api: { llm: { models }, sessions: { history } } as never,
    current: () => session ? 'receiving-session' as never : undefined, save,
    useSpeed: bindSnapshotSelector(speed), useModel: bindSnapshotSelector(model), t: makeTranslate(en) }
  return { props, speed, model, models, history, save }
}

it('uses the latest request route and provider-reported tier while saving an explicit preference', async () => {
  const p = owner()
  p.history.mockResolvedValueOnce(ok({ events: [
    { event: { type: 'user/message', data: {} } },
    { event: { type: 'request/header', data: { header: { config: {
      provider: 'provider', model: 'fast', requestedServiceTier: 'priority',
    } } } } },
    { event: { type: 'assistant/chunk', data: { chunk: { type: 'text-delta' } } } },
    { event: { type: 'assistant/chunk', data: { chunk: { type: 'finish', serviceTier: 'priority' } } } },
  ] }))
  render(<SpeedPreferenceRow {...p.props} />)
  await waitFor(() => { expect(screen.getByRole<HTMLOptionElement>('option', { name: 'Priority' }).disabled).toBe(false) })
  expect(screen.getByText(`${en['speed.requested']}: priority. ${en['speed.actual']}: priority`)).toBeDefined()
  expect(p.history).toHaveBeenCalledExactlyOnceWith({ sessionId: 'receiving-session', maxMessages: 1 })
  fireEvent.change(screen.getByRole('combobox', { name: en['speed.title'] }), { target: { value: 'priority' } })
  await screen.findByText(en['speed.applies'])
  expect(p.save).toHaveBeenCalledExactlyOnceWith('priority')
})

it.each([{ serviceTier: 'priority' }, {}])('uses request fallbacks without inventing a reported tier: %o', async (config) => {
  const p = owner()
  p.history.mockResolvedValueOnce(ok({ events: [{ event: { type: 'request/header', data: { header: {
    config: { provider: 'provider', model: 'standard', ...config },
  } } } }] }))
  render(<SpeedPreferenceRow {...p.props} />)
  await screen.findByText(`${en['speed.requested']}: ${config.serviceTier ?? 'standard'}. ${en['speed.actual']}: ${en['speed.unknown']}`)
  expect(screen.getByRole<HTMLOptionElement>('option', { name: 'Priority' }).disabled).toBe(true)
})

it('handles an unavailable speed setting or model without fetching another session', async () => {
  const p = owner(false)
  p.speed.update((state) => { state.value = undefined })
  p.model.update((state) => { state.value = undefined })
  render(<SpeedPreferenceRow {...p.props} />)
  await waitFor(() => { expect(p.models).toHaveBeenCalledOnce() })
  expect(screen.queryByRole('combobox')).toBeNull()
  act(() => { p.speed.update((state) => { state.value = { tier: 'standard' } }) })
  expect(screen.getByRole<HTMLOptionElement>('option', { name: 'Priority' }).disabled).toBe(true)
  expect(p.history).not.toHaveBeenCalled()
})

it.each(['catalog-refused', 'catalog-rejected', 'history-refused', 'history-rejected'] as const)(
  'reports lookup failure through the existing control: %s', async (failure) => {
    const p = owner()
    const request = failure.startsWith('catalog') ? p.models : p.history
    if (failure.endsWith('refused')) request.mockResolvedValueOnce({ result: { ok: false, error: { message: failure } } })
    else request.mockRejectedValueOnce(failure)
    render(<SpeedPreferenceRow {...p.props} />)
    expect((await screen.findByRole('alert')).textContent).toBe(failure)
  },
)

it.each(['resolve', 'reject'] as const)('ignores catalog and history responses after unmount: %s', async (outcome) => {
  const p = owner()
  const models = Promise.withResolvers<unknown>()
  const history = Promise.withResolvers<unknown>()
  p.models.mockReturnValueOnce(models.promise)
  p.history.mockReturnValueOnce(history.promise)
  const view = render(<SpeedPreferenceRow {...p.props} />)
  view.unmount()
  await act(async () => {
    if (outcome === 'resolve') { models.resolve(ok({ groups: catalog })); history.resolve(ok({ events: [] })) }
    else { models.reject(new Error('Old catalog')); history.reject(new Error('Old history')) }
    await Promise.allSettled([models.promise, history.promise])
  })
  expect(screen.queryByRole('alert')).toBeNull()
  expect(screen.queryByRole('combobox')).toBeNull()
})
