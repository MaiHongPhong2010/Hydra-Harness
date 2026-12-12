import { describe, expect, it } from 'vitest'
import { AbstractApiClient } from '../src/fetch/client.ts'
import type { ClientRequest, RpcResponse } from '../src/api/rpc.ts'
import { authorizationListValueSchema } from '../src/api/authorization.schema.ts'

class AccountClient extends AbstractApiClient {
  readonly requests: { path: string; body: ClientRequest; signal?: AbortSignal | null }[] = []
  constructor(private readonly value: unknown) { super() }
  protected doFetch(url: URL, init?: RequestInit): Promise<Response> {
    if (typeof init?.body !== 'string') throw new Error('Expected a JSON account request.')
    const request = JSON.parse(init.body) as ClientRequest
    this.requests.push({ path: url.pathname, body: request, ...init.signal === undefined ? {} : { signal: init.signal } })
    return Promise.resolve(Response.json({ type: 'server-response', rpcId: request.rpcId, result: { ok: true, value: this.value } }))
  }
}

const request = { accountId: 'record-revision', client: { version: '1.2.3', locale: 'vi-VN', timezoneOffsetSeconds: 25_200 } }
const notification = {
  id: 'notice-1', createdAt: '2026-12-11T00:00:00Z', displayUntil: null, title: 'Wallet update', body: 'Localized plain text',
  actions: [
    { label: 'Accounts', style: 'primary', target: { type: 'app_route', name: 'account' } },
    { label: 'Dismiss', style: 'secondary', target: { type: 'dismiss' } },
  ], data: { business: ['value', 1, null] },
}

describe('optional native DeepSeek account carrier', () => {
  it('routes all five operations with account metadata and caller cancellation', async () => {
    const cases: {
      method: string
      value: unknown
      payload: unknown
      invoke: (client: AccountClient, signal: AbortSignal) => Promise<RpcResponse<unknown>>
    }[] = [
      { method: 'profile', value: { status: 'ready', value: { id: 'user-id', name: null, contact: 'p***@example.com', avatarUrl: null } },
        payload: request, invoke: (client, signal) => client.deepseekAccount.profile(request, signal) },
      {
        method: 'balance',
        value: {
          status: 'ready', value: [{ currency: 'CNY', balance: '12345678901234567890.0000000001' }],
          bonusWallets: [{ currency: 'USD', balance: '0E-16' }],
        },
        payload: request, invoke: (client, signal) => client.deepseekAccount.balance(request, signal),
      },
      { method: 'notifications', value: { nextPollAfterSeconds: 5.5, notifications: [notification] }, payload: request,
        invoke: (client, signal) => client.deepseekAccount.notifications(request, signal) },
      { method: 'notificationContent', value: notification, payload: { ...request, id: 'notice-1' },
        invoke: (client, signal) => client.deepseekAccount.notificationContent({ ...request, id: 'notice-1' }, signal) },
      { method: 'notificationEvent', value: true, payload: { ...request, id: 'notice-1', event: 'cta_clicked' },
        invoke: (client, signal) => client.deepseekAccount.notificationEvent({ ...request, id: 'notice-1', event: 'cta_clicked' }, signal) },
    ]
    for (const entry of cases) {
      const client = new AccountClient(entry.value)
      const abort = new AbortController()
      const response = await entry.invoke(client, abort.signal)
      expect(response.result).toEqual({ ok: true, value: entry.value })
      const sent = client.requests[0]
      if (sent === undefined) throw new Error('Expected one recorded account request.')
      expect(sent.path).toBe(`/api/deepseekAccount.${entry.method}`)
      expect(sent.body).toEqual({ type: 'client-request', method: `deepseekAccount.${entry.method}`, rpcId: response.rpcId, payload: entry.payload })
      expect(sent.signal?.aborted).toBe(false)
      abort.abort()
      expect(sent.signal?.aborted).toBe(true)
    }
  })

  it('keeps independent failed and unavailable outcomes without inventing profile or balances', async () => {
    for (const value of [{ status: 'failed' }, null]) {
      const client = new AccountClient(value)
      expect((await client.deepseekAccount.profile({ accountId: 'current' })).result).toEqual({ ok: true, value })
      expect((await client.deepseekAccount.balance({ accountId: 'current' })).result).toEqual({ ok: true, value })
    }
    const client = new AccountClient(null)
    expect((await client.deepseekAccount.notifications(request)).result).toEqual({ ok: true, value: null })
    expect((await client.deepseekAccount.notificationContent({ ...request, id: 'notice-1' })).result).toEqual({ ok: true, value: null })
    expect((await new AccountClient(false).deepseekAccount.notificationEvent({ ...request, id: 'notice-1', event: 'displayed' })).result)
      .toEqual({ ok: true, value: false })
  })

  it('rejects malformed normalized values and unsupported notification actions', async () => {
    await expect(new AccountClient({ status: 'ready', value: { id: null, name: 3, contact: null } }).deepseekAccount.profile(request))
      .rejects.toThrow()
    await expect(new AccountClient({ status: 'ready', value: [{ currency: 'CNY', balance: 0 }], bonusWallets: [] }).deepseekAccount.balance(request))
      .rejects.toThrow()
    for (const value of [
      { nextPollAfterSeconds: 0, notifications: [] },
      { nextPollAfterSeconds: 2_147_484, notifications: [] },
      { nextPollAfterSeconds: 1, notifications: [{ ...notification, actions: [{ label: 'External', style: 'primary', target: { type: 'url', url: 'https://example.com' } }] }] },
    ]) await expect(new AccountClient(value).deepseekAccount.notifications(request)).rejects.toThrow()
    await expect(new AccountClient({ ...notification, displayUntil: 'invalid' }).deepseekAccount.notificationContent({ ...request, id: 'notice-1' }))
      .rejects.toThrow()
    await expect(new AccountClient({ acked: true }).deepseekAccount.notificationEvent({ ...request, id: 'notice-1', event: 'dismissed' }))
      .rejects.toThrow()
  })

  it('preserves optional native Platform links and accepts ordinary authorization entries', () => {
    const entry = { key: 'deepseek-account/web', label: 'DeepSeek', methods: [{ id: 'web', label: 'Browser' }], inFlight: false, accounts: [],
      platformLinks: { usageUrl: 'https://platform.deepseek.com/usage', topUpUrl: 'https://platform.deepseek.com/top_up' } }
    expect(authorizationListValueSchema.parse({ entries: [entry] })).toEqual({ entries: [entry] })
    const legacy = { key: 'other-provider/web', label: 'Other', methods: [{ id: 'web', label: 'Browser' }], inFlight: false, accounts: [] }
    expect(authorizationListValueSchema.parse({ entries: [legacy] })).toEqual({ entries: [legacy] })
    expect(() => authorizationListValueSchema.parse({ entries: [{ ...entry, platformLinks: { usageUrl: 'https://platform.deepseek.com/usage' } }] }))
      .toThrow()
  })
})
