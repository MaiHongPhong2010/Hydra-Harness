// @vitest-environment jsdom
/** Account detail reads retain decimal precision and independent current-account ownership. */
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import type { DeepSeekAccountBalanceValue, DeepSeekAccountProfileValue, IApiClient, RpcResponse } from '@hydraharness/harness-api-remotes/client'
import { DeepSeekAccountDetails } from '../src/client/DeepSeekAccountDetails.tsx'
import { ProviderAccounts } from '../src/client/ProviderAccounts.tsx'
import { en } from '../src/client/locales.ts'

afterEach(cleanup)
const t = (key: keyof typeof en) => en[key]
const ok = <T,>(value: T): RpcResponse<T> => ({ rpcId: 'details-test' as never, result: { ok: true, value } })
type Api = Pick<NonNullable<IApiClient['deepseekAccount']>, 'profile' | 'balance'>
const readyProfile = (name = 'Alice'): DeepSeekAccountProfileValue => ({ status: 'ready', value: { id: null, name, contact: 'a***@example.test' } })
const readyBalance = (): DeepSeekAccountBalanceValue => ({ status: 'ready', value: [
  { currency: 'CNY', balance: '12.340000000000000001' }, { currency: 'USD', balance: '0E-16' },
], bonusWallets: [{ currency: 'USD', balance: '1e-999' }, { currency: 'CNY', balance: '0E+10' }, { currency: 'CNY', balance: '-2' }] })

it('shows exact wallet strings before a slow profile and uses only Host-owned links', async () => {
  const profile = Promise.withResolvers<RpcResponse<DeepSeekAccountProfileValue>>()
  const api: Api = { profile: vi.fn(() => profile.promise), balance: vi.fn(async () => ok(readyBalance())) }
  render(<DeepSeekAccountDetails accountId="current" api={api} links={{ usageUrl: 'http://127.0.0.1/usage', topUpUrl: 'http://127.0.0.1/top_up' }} disabled={false} t={t} />)
  await screen.findByText('CNY 12.340000000000000001')
  screen.getByText('USD 0E-16')
  screen.getByText('USD 1e-999')
  screen.getByText(en.deepseekProfileLoading)
  expect(screen.queryByText('CNY 0E+10')).toBeNull()
  expect(screen.queryByText('CNY -2')).toBeNull()
  expect(screen.getByRole('link', { name: en.deepseekPlatformUsage }).getAttribute('href')).toBe('http://127.0.0.1/usage')
  expect(screen.getByRole('link', { name: en.deepseekPlatformTopUp }).getAttribute('href')).toBe('http://127.0.0.1/top_up')
  await act(async () => { profile.resolve(ok(readyProfile())) })
  screen.getByText('Alice')
  screen.getByText('a***@example.test')
})

it('refreshes independent results and never turns a failed wallet request into zero', async () => {
  const balance = Promise.withResolvers<RpcResponse<DeepSeekAccountBalanceValue>>()
  const profile = vi.fn<Api['profile']>(async () => ok(readyProfile()))
  const wallet = vi.fn<Api['balance']>(async () => ok(readyBalance()))
  const api: Api = { profile, balance: wallet }
  render(<DeepSeekAccountDetails accountId="current" api={api} links={undefined} disabled={false} t={t} />)
  await screen.findByText('Alice')
  await screen.findByText('CNY 12.340000000000000001')
  profile.mockResolvedValueOnce(ok(readyProfile('Alice updated')))
  wallet.mockImplementationOnce(() => balance.promise)
  fireEvent.click(screen.getByRole('button', { name: en.deepseekDetailsRefresh }))
  await screen.findByText('Alice updated')
  screen.getByText(en.deepseekBalanceLoading)
  expect(screen.queryByText('CNY 12.340000000000000001')).toBeNull()
  await act(async () => { balance.resolve(ok({ status: 'failed' })) })
  screen.getByText(en.deepseekBalanceUnavailable)
  screen.getByText('Alice updated')
  expect(screen.queryByText(/^CNY 0$/u)).toBeNull()
  expect(screen.queryByRole('link')).toBeNull()
})

it.each([null, { status: 'failed' } as const])('keeps profile failures separate from ready wallets (%j)', async (profile) => {
  const api: Api = { profile: async () => ok(profile), balance: async () => ok(readyBalance()) }
  render(<DeepSeekAccountDetails accountId="current" api={api} links={undefined} disabled={false} t={t} />)
  await screen.findByText(en.deepseekProfileUnavailable)
  await screen.findByText('CNY 12.340000000000000001')
})

it('shows unavailable account fields and an empty wallet without inventing values', async () => {
  const api: Api = {
    profile: async () => ok({ status: 'ready', value: { id: null, name: null, contact: null } }),
    balance: async () => ok({ status: 'ready', value: [], bonusWallets: [] }),
  }
  render(<DeepSeekAccountDetails accountId="current" api={api} links={undefined} disabled t={t} />)
  await screen.findByText(en.deepseekContactUnavailable)
  await screen.findByText(en.deepseekBalanceUnavailable)
  expect(screen.getByRole<HTMLButtonElement>('button', { name: en.deepseekDetailsRefresh }).disabled).toBe(true)
})

it.each(['protocol', 'transport'] as const)('keeps independent failure states on %s errors', async (kind) => {
  const failed: RpcResponse<never> = {
    rpcId: 'details-failed' as never, result: { ok: false, error: { code: 'internal', message: 'offline', details: {} } },
  }
  const api: Api = {
    profile: kind === 'protocol' ? async () => failed : async () => { throw new Error('offline') },
    balance: kind === 'protocol' ? async () => failed : async () => { throw new Error('offline') },
  }
  render(<DeepSeekAccountDetails accountId="current" api={api} links={undefined} disabled={false} t={t} />)
  await screen.findByText(en.deepseekProfileUnavailable)
  await screen.findByText(en.deepseekBalanceUnavailable)
})

it.each(['resolve', 'reject'] as const)('ignores late %s results from both account detail reads after unmount', async (outcome) => {
  const profile = Promise.withResolvers<RpcResponse<DeepSeekAccountProfileValue>>()
  const balance = Promise.withResolvers<RpcResponse<DeepSeekAccountBalanceValue>>()
  const api: Api = { profile: () => profile.promise, balance: () => balance.promise }
  const view = render(<DeepSeekAccountDetails accountId="current" api={api} links={undefined} disabled={false} t={t} />)
  view.unmount()
  await act(async () => {
    if (outcome === 'resolve') { profile.resolve(ok(readyProfile())); balance.resolve(ok(readyBalance())) }
    else { profile.reject(new Error('disconnected')); balance.reject(new Error('disconnected')) }
  })
  expect(view.container.childElementCount).toBe(0)
})

it('aborts superseded and withdrawn detail reads and hides signed-out account data', async () => {
  const key = 'deepseek-account-platform/default'
  let account = 'first'
  const accounts = { list: vi.fn(async () => ok({ entries: [{ key, label: 'DeepSeek Account', methods: [{ id: 'browser', label: 'Browser' }], inFlight: false,
    accounts: account === '' ? [] : [{ id: account, label: account }] }] })), usage: vi.fn(), cancel: vi.fn(), logout: vi.fn() }
  const first = Promise.withResolvers<RpcResponse<DeepSeekAccountProfileValue>>()
  const profile = vi.fn<Api['profile']>(request => request.accountId === 'first' ? first.promise : Promise.resolve(ok(readyProfile('Second account'))))
  const balance = vi.fn<Api['balance']>(async () => ok(readyBalance()))
  const api = { profile, balance }
  const onBusy = vi.fn()
  const view = render(<ProviderAccounts flowKey={key} api={accounts as never} deepseekAccount={api} accountsRevision={1}
    currentAccountIds={['first']} t={t} disabled={false} onBusy={onBusy} />)
  await screen.findByText('CNY 12.340000000000000001')
  expect(accounts.usage).not.toHaveBeenCalled()
  expect(screen.queryByText(en.accountsHint)).toBeNull()
  expect(screen.getByRole('button', { name: en.deepseekHideDetails.replace('{account}', 'first') }).textContent).toBe(en.deepseekAccountDetailsButton)
  const signal = profile.mock.calls[0]?.[1]
  account = 'second'
  view.rerender(<ProviderAccounts flowKey={key} api={accounts as never} deepseekAccount={api} accountsRevision={2}
    currentAccountIds={['second']} t={t} disabled={false} onBusy={onBusy} />)
  await screen.findByText('Second account')
  expect(signal?.aborted).toBe(true)
  await act(async () => { first.resolve(ok(readyProfile('Stale first account'))) })
  expect(screen.queryByText('Stale first account')).toBeNull()
  account = ''
  view.rerender(<ProviderAccounts flowKey={key} api={accounts as never} deepseekAccount={api} accountsRevision={3}
    currentAccountIds={[]} t={t} disabled={false} onBusy={onBusy} />)
  await screen.findByText(en.accountsEmpty)
  expect(screen.queryByRole('group', { name: en.deepseekAccountDetails })).toBeNull()
  expect(accounts.logout).not.toHaveBeenCalled()
})

it('removes DeepSeek sign-in instructions after authorization while retaining the connected status', async () => {
  const key = 'deepseek-account-platform/default'
  let connected = false
  const api = {
    list: async () => ok({ entries: [{ key, label: 'DeepSeek Account', methods: [{ id: 'browser', label: 'Browser' }], inFlight: false,
      accounts: connected ? [{ id: 'current', label: 'DeepSeek Account' }] : [] }] }),
    begin: async () => { connected = true; return ok({ attemptId: 'sign-in' }) },
    state: async () => ok({ attempt: { id: 'sign-in', status: 'authorized', notice: { message: 'Completing DeepSeek sign-in.' } } }),
    cancel: vi.fn(),
  }
  render(<ProviderAccounts flowKey={key} api={api as never} t={t} disabled={false} onBusy={vi.fn()} mode="add" />)
  const add = screen.getByRole<HTMLButtonElement>('button', { name: en.accountAdd })
  await waitFor(() => { expect(add.disabled).toBe(false) })
  fireEvent.click(add)
  await screen.findByText(en.accountAdded)
  expect(screen.queryByText('Completing DeepSeek sign-in.')).toBeNull()
})

it('opens and closes details without an inventory revision token', async () => {
  const key = 'deepseek-account-platform/default'
  const accounts = { list: async () => ok({ entries: [{ key, label: 'DeepSeek', methods: [], inFlight: false, accounts: [{ id: 'current', label: 'Current' }] }] }), cancel: vi.fn() }
  const deepseek = { profile: async () => ok(readyProfile()), balance: async () => ok(readyBalance()) }
  render(<ProviderAccounts flowKey={key} api={accounts as never} deepseekAccount={deepseek} t={t} disabled={false} onBusy={vi.fn()} />)
  await screen.findByText('Alice')
  fireEvent.click(screen.getByRole('button', { name: en.deepseekHideDetails.replace('{account}', 'Current') }))
  expect(screen.queryByText('Alice')).toBeNull()
  fireEvent.click(screen.getByRole('button', { name: en.deepseekShowDetails.replace('{account}', 'Current') }))
  await screen.findByText('Alice')
})
