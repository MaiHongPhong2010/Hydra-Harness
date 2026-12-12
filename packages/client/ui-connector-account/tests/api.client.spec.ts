// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { api, authorizationUrl } from '../src/client/api.ts'

const account = { id: 'vendor', packageName: '@acme/vendor', title: 'Vendor', hint: '', state: 'unchecked', operations: [{ id: 'check', label: 'Check' }] }

afterEach(() => { vi.unstubAllGlobals() })

function sent(init: RequestInit): { type: string; method: string; rpcId: string; payload: object } {
  if (typeof init.body !== 'string') throw new Error('Expected a JSON request')
  return JSON.parse(init.body) as { type: string; method: string; rpcId: string; payload: object }
}

describe('connector account transport', () => {
  it.each([
    { title: '' }, { hint: 1 }, { hint: 'x'.repeat(8193) }, { botId: 1 }, { operations: 'wrong' },
    { operations: [{ id: 'check', label: '' }] }, { operations: [{ id: 'check', label: 'Check', confirmation: 'unknown' }] },
    { operations: [{ id: 'check', label: 'Check' }, { id: 'check', label: 'Again' }] },
    { active: null }, { active: { id: '', operation: 'check', phase: 'running', cancellable: true } },
    { active: { id: 'run', operation: 1, phase: 'running', cancellable: true } },
    { active: { id: 'run', operation: 'check', phase: 'invalid', cancellable: true } },
    { active: { id: 'run', operation: 'check', phase: 'running', cancellable: 1 } },
    { active: { id: 'run', operation: 'check', phase: 'running', cancellable: true, stage: 1 } },
    { active: { id: 'run', operation: 'check', phase: 'running', cancellable: true, stage: 'invalid' } },
    { active: { id: 'run', operation: 'check', phase: 'running', cancellable: true, authorizationUrl: 1 } },
    { lastOutcome: null }, { lastOutcome: { operation: '', status: 'succeeded' } },
    { lastOutcome: { operation: 'check', status: 'invalid' } },
    { lastOutcome: { operation: 'check', status: 'failed', error: null } },
    { lastOutcome: { operation: 'check', status: 'failed', error: { code: '' } } },
    { lastOutcome: { operation: 'check', status: 'failed', error: { code: 'failed', exitCode: 1.5 } } },
  ])('rejects malformed credential-free account fields %j', async (fields) => {
    vi.stubGlobal('fetch', vi.fn(async (_url: URL, init: RequestInit) => Response.json({
      type: 'server-response', rpcId: sent(init).rpcId, result: { ok: true, value: { accounts: [{ ...account, ...fields }] } },
    })))
    await expect(api.list(new AbortController().signal)).rejects.toThrow('Invalid connector account response.')
  })

  it('admits complete running operations and preserves acknowledged errors without exposing credentials', async () => {
    const view = { ...account, active: { id: 'run', operation: 'check', phase: 'running', cancellable: true, stage: 'preparing', authorizationUrl: 'https://auth.invalid/' },
      lastOutcome: { operation: 'check', status: 'failed', error: { code: 'failed', exitCode: 2 } } }
    vi.stubGlobal('fetch', vi.fn(async (_url: URL, init: RequestInit) => Response.json({
      type: 'server-response', rpcId: sent(init).rpcId, result: { ok: true, value: { accounts: [view] } },
    })))
    expect(await api.list(new AbortController().signal)).toEqual([view])
  })

  it('rejects HTTP account failures and malformed or overlong watch frames', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response(null, { status: 503 })))
    await expect(api.list(new AbortController().signal)).rejects.toThrow('Connector account request failed.')
    for (const text of ['null\n', 'x'.repeat(4 * 1024 * 1024 + 1), 'x'.repeat(4 * 1024 * 1024 + 1) + '\n']) {
      vi.stubGlobal('fetch', vi.fn(async () => new Response(text, { headers: { 'content-type': 'application/x-ndjson' } })))
      await expect(api.watch!(new AbortController().signal, vi.fn())).rejects.toThrow()
    }
  })

  it('ignores buffered snapshots after cancellation and settles failed reader cancellation', async () => {
    const controller = new AbortController()
    const canceled = vi.fn(async () => { throw new Error('The transport closed') })
    vi.stubGlobal('fetch', vi.fn(async () => new Response(new ReadableStream<Uint8Array>({
      start(stream) { stream.enqueue(new TextEncoder().encode('{"accounts":[]}\n{"accounts":[]}\n')) }, cancel: canceled,
    }), { headers: { 'content-type': 'application/x-ndjson' } })))
    const receive = vi.fn(() => { controller.abort() })
    expect(await api.watch!(controller.signal, receive)).toBe(true)
    expect(receive).toHaveBeenCalledOnce()
    expect(canceled).toHaveBeenCalledOnce()
    vi.stubGlobal('fetch', vi.fn(async () => new Response(new ReadableStream<Uint8Array>({
      start(stream) { stream.enqueue(new TextEncoder().encode('null\n')) }, cancel: canceled,
    }), { headers: { 'content-type': 'application/x-ndjson' } })))
    await expect(api.watch!(new AbortController().signal, vi.fn())).rejects.toThrow('Invalid connector account response.')
    expect(canceled).toHaveBeenCalledTimes(2)
  })
  it.each(['scope', 'rejected', 'expired', 'binding'] as const)('admits MCP %s renewal state through requests and watched snapshots', async (reauthorizationReason) => {
    const view = { ...account, id: 'mcp:linear', state: 'disconnected', reauthorizationReason,
      operations: [{ id: 'connect', label: reauthorizationReason === 'scope' ? 'Grant additional access' : 'Reconnect' }] }
    vi.stubGlobal('fetch', vi.fn(async (url: URL, init: RequestInit) => url.pathname.endsWith('/watch')
      ? new Response(JSON.stringify({ accounts: [view] }) + '\n', { headers: { 'content-type': 'application/x-ndjson' } })
      : Response.json({ type: 'server-response', rpcId: sent(init).rpcId, result: { ok: true, value: { accounts: [view] } } })))
    const signal = new AbortController().signal
    expect(await api.list(signal)).toEqual([view])
    const receive = vi.fn()
    expect(await api.watch!(signal, receive)).toBe(true)
    expect(receive).toHaveBeenCalledWith([view])
  })

  it.each([
    { id: 'mcp:linear', state: 'disconnected', reauthorizationReason: 'private-provider-details' },
    { id: 'mcp:linear', state: 'disconnected', reauthorizationReason: null },
    { id: 'mcp:linear', state: 'disconnected', reauthorizationReason: 17 },
    { id: 'vendor', state: 'disconnected', reauthorizationReason: 'scope' },
    { id: 'mcp:linear', state: 'connected', reauthorizationReason: 'scope' },
  ])('rejects malformed or inconsistent renewal fields $id $state $reauthorizationReason', async (fields) => {
    const view = { ...account, ...fields }
    vi.stubGlobal('fetch', vi.fn(async (url: URL, init: RequestInit) => url.pathname.endsWith('/watch')
      ? new Response(JSON.stringify({ accounts: [view] }) + '\n', { headers: { 'content-type': 'application/x-ndjson' } })
      : Response.json({ type: 'server-response', rpcId: sent(init).rpcId, result: { ok: true, value: { accounts: [view] } } })))
    const signal = new AbortController().signal
    await expect(api.list(signal)).rejects.toThrow('Invalid connector account response.')
    const receive = vi.fn()
    await expect(api.watch!(signal, receive)).rejects.toThrow('Invalid connector account response.')
    expect(receive).not.toHaveBeenCalled()
  })

  it('follows validated snapshots across split UTF-8 chunks and heartbeat lines using the transport hook', async () => {
    const view = { ...account, title: 'Kết nối' }
    const bytes = new TextEncoder().encode('\n' + JSON.stringify({ accounts: [view] }) + '\n' + JSON.stringify({ accounts: [] }) + '\n')
    const chunks = [bytes.slice(0, 100), bytes.slice(100, 101), bytes.slice(101)]
    const send = vi.fn(async () => new Response(new ReadableStream<Uint8Array>({
      start(controller) { for (const chunk of chunks) controller.enqueue(chunk); controller.close() },
    }), { headers: { 'content-type': 'application/x-ndjson; charset=utf-8' } }))
    vi.stubGlobal('__HYDRA_TRANSPORT__', { fetch: send })
    const signal = new AbortController().signal
    const receive = vi.fn()
    expect(await api.watch!(signal, receive)).toBe(true)
    expect(receive.mock.calls).toEqual([[[view]], [[]]])
    expect(send).toHaveBeenCalledWith(new URL('api/connectorAccounts/watch', document.baseURI), expect.objectContaining({
      method: 'POST', signal, mode: 'same-origin', credentials: 'same-origin', redirect: 'error', cache: 'no-store',
    }))
    expect((send.mock.calls[0] as unknown as [URL, RequestInit])[1].body).toBeUndefined()
  })

  it.each([404, 405, 501])('uses polling when the watch route returns HTTP %s', async (status) => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response(null, { status })))
    expect(await api.watch!(new AbortController().signal, vi.fn())).toBe(false)
  })

  it.each([401, 403])('stops automatic requests after watch admission returns HTTP %s', async (status) => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response(null, { status })))
    expect(await api.watch!(new AbortController().signal, vi.fn())).toBe('denied')
  })

  it.each([
    ['wrong media type', '{}\n', 'application/json'],
    ['invalid accounts', '{"accounts":[{}]}\n', 'application/x-ndjson'],
    ['duplicate accounts', JSON.stringify({ accounts: [account, account] }) + '\n', 'application/x-ndjson'],
    ['incomplete frame', '{"accounts":[]}', 'application/x-ndjson'],
    ['oversized frame', '文'.repeat(1_400_000) + '\n', 'application/x-ndjson'],
  ])('rejects a watch response with %s', async (_label, body, contentType) => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response(body, { headers: { 'content-type': contentType } })))
    const receive = vi.fn()
    await expect(api.watch!(new AbortController().signal, receive)).rejects.toThrow()
    expect(receive).not.toHaveBeenCalled()
  })

  it('cancels a pending watch reader when its owner aborts', async () => {
    const cancelled = vi.fn()
    const stream = new ReadableStream<Uint8Array>({ cancel: cancelled })
    vi.stubGlobal('fetch', vi.fn(async () => new Response(stream, { headers: { 'content-type': 'application/x-ndjson' } })))
    const controller = new AbortController()
    const pending = api.watch!(controller.signal, vi.fn())
    await Promise.resolve()
    controller.abort()
    await pending
    expect(cancelled).toHaveBeenCalledTimes(1)
  })

  it('correlates each advertised action with the local Host response', async () => {
    const send = vi.fn(async (url: URL, init: RequestInit) => {
      const message = sent(init)
      expect(url.origin).toBe(new URL(document.baseURI).origin)
      expect(message.type).toBe('client-request')
      expect(url.pathname).toBe('/api/' + message.method)
      return Response.json({ type: 'server-response', rpcId: message.rpcId, result: { ok: true, value: { accounts: [account] } } })
    })
    vi.stubGlobal('__HYDRA_TRANSPORT__', { fetch: send })
    const signal = new AbortController().signal
    expect(await api.list(signal)).toEqual([account])
    await api.start('vendor', 'check', signal)
    await api.cancel('vendor', 'operation-1', signal)
    expect(send.mock.calls.map(([, init]) => sent(init).payload)).toEqual([
      {}, { id: 'vendor', operation: 'check' }, { id: 'vendor', operationId: 'operation-1' },
    ])
    expect(send.mock.calls.every(([, init]) => init.signal === signal)).toBe(true)
  })

  it('rejects mismatched or duplicate account views and hides Host error text', async () => {
    const controller = new AbortController()
    const send = vi.fn(async (_url: URL, init: RequestInit) => {
      const message = sent(init)
      return Response.json({ type: 'server-response', rpcId: message.rpcId, result: { ok: false, error: { message: 'private-token-content' } } })
    })
    vi.stubGlobal('fetch', send)
    await expect(api.list(controller.signal)).rejects.toThrow('Connector account request failed.')
    send.mockImplementationOnce(async () => Response.json({ type: 'server-response', rpcId: 'other', result: { ok: true, value: { accounts: [] } } }))
    await expect(api.list(controller.signal)).rejects.toThrow('Connector account request failed.')
    send.mockImplementationOnce(async (_url: URL, init: RequestInit) => Response.json({
      type: 'server-response', rpcId: sent(init).rpcId,
      result: { ok: true, value: { accounts: [account, account] } },
    }))
    await expect(api.list(controller.signal)).rejects.toThrow('Invalid connector account response.')
  })

  it('admits only HTTPS sign-in links with no embedded credentials', () => {
    expect(authorizationUrl('https://signin.vendor.test/oauth?code=one')).toBe('https://signin.vendor.test/oauth?code=one')
    for (const url of ['javascript:alert(1)', 'https://user:pass@vendor.test', 'http://vendor.test', 'file:///private', 'broken']) {
      expect(authorizationUrl(url)).toBeUndefined()
    }
    expect(authorizationUrl(undefined)).toBeUndefined()
  })

  it('admits literal loopback HTTP only for MCP account offers', () => {
    for (const url of ['http://127.0.0.1:43123/authorize?state=one', 'http://[::1]:43123/authorize']) {
      expect(authorizationUrl(url, 'mcp:work_docs')).toBe(url)
      expect(authorizationUrl(url, 'vendor')).toBeUndefined()
    }
    for (const url of ['http://localhost:43123/authorize', 'http://192.168.1.1/auth', 'http://127.0.0.1.evil.test/auth',
      'http://user:secret@127.0.0.1/auth', 'javascript:alert(1)', 'file:///auth']) {
      expect(authorizationUrl(url, 'mcp:work_docs')).toBeUndefined()
    }
  })

  it('uses the shared account decoder and operation payloads for MCP server names', async () => {
    const mcp = { ...account, id: 'mcp:work_docs', packageName: 'mcp:work_docs', title: 'work_docs', hint: 'Remote MCP account',
      vendor: 'mcp', displayName: 'work_docs', state: 'signed-out', operations: [
        { id: 'connect', label: 'Connect' }, { id: 'reconnect', label: 'Reconnect' }, { id: 'retry', label: 'Retry' },
        { id: 'sign-out', label: 'Sign out', confirmation: 'sign-out' },
      ] }
    let view: object = mcp
    const send = vi.fn(async (_url: URL, init: RequestInit) => Response.json({
      type: 'server-response', rpcId: sent(init).rpcId, result: { ok: true, value: { accounts: [view] } },
    }))
    vi.stubGlobal('fetch', send)
    const signal = new AbortController().signal
    for (const state of ['signed-out', 'connected']) {
      view = { ...mcp, state }
      expect(await api.list(signal)).toEqual([view])
    }
    await api.start(mcp.id, 'reconnect', signal)
    await api.start(mcp.id, 'sign-out', signal, true)
    await api.cancel(mcp.id, 'mcp-operation', signal)
    expect(send.mock.calls.slice(-3).map(([, init]) => sent(init).payload)).toEqual([
      { id: 'mcp:work_docs', operation: 'reconnect' },
      { id: 'mcp:work_docs', operation: 'sign-out', confirmed: true },
      { id: 'mcp:work_docs', operationId: 'mcp-operation' },
    ])
  })

  it('preserves typed bot details and sends confirmation only after explicit consent', async () => {
    const wecom = { ...account, state: 'connected', botId: 'bot-17',
      operations: [{ id: 'connect', label: 'Replace bot', confirmation: 'replace-bot' }],
      active: { id: 'run-1', operation: 'connect', phase: 'running', stage: 'checking', cancellable: false } }
    const send = vi.fn(async (_url: URL, init: RequestInit) => Response.json({
      type: 'server-response', rpcId: sent(init).rpcId, result: { ok: true, value: { accounts: [wecom] } },
    }))
    vi.stubGlobal('fetch', send)
    const signal = new AbortController().signal
    expect(await api.list(signal)).toEqual([wecom])
    await api.start('vendor', 'connect', signal, false)
    await api.start('vendor', 'connect', signal, true)
    expect(send.mock.calls.slice(1).map(([, init]) => sent(init).payload)).toEqual([
      { id: 'vendor', operation: 'connect' }, { id: 'vendor', operation: 'connect', confirmed: true },
    ])
    for (const fields of [{ botId: 12 }, { operations: [{ id: 'connect', label: 'Connect', confirmation: 'unknown' }] },
      { active: { ...wecom.active, stage: 'unknown' } }]) {
      send.mockImplementationOnce(async (_url: URL, init: RequestInit) => Response.json({
        type: 'server-response', rpcId: sent(init).rpcId,
        result: { ok: true, value: { accounts: [{ ...wecom, ...fields }] } },
      }))
      await expect(api.list(signal)).rejects.toThrow('Invalid connector account response.')
    }
  })

  it('admits Feishu states and display fields while rejecting malformed identity details', async () => {
    const feishu = { ...account, appId: 'cli-app-17', userName: 'Fixture User',
      operations: [
        { id: 'link-app', label: 'Link application', confirmation: 'replace-app' },
        { id: 'sign-out', label: 'Sign out', confirmation: 'sign-out' },
      ] }
    let view: object = feishu
    vi.stubGlobal('fetch', vi.fn(async (_url: URL, init: RequestInit) => Response.json({
      type: 'server-response', rpcId: sent(init).rpcId, result: { ok: true, value: { accounts: [view] } },
    })))
    const signal = new AbortController().signal
    for (const state of ['not-installed', 'unconfigured', 'signed-out', 'unverified', 'connected']) {
      view = { ...feishu, state }
      expect(await api.list(signal)).toEqual([view])
    }
    for (const stage of ['configuring', 'verifying', 'signing-out']) {
      view = { ...feishu, active: { id: 'run-1', operation: 'sign-in', phase: 'running', stage, cancellable: false } }
      expect(await api.list(signal)).toEqual([view])
    }
    for (const fields of [{ appId: 17 }, { userName: [] }, { userName: '' }, { state: 'verified-other' }]) {
      view = { ...feishu, ...fields }
      await expect(api.list(signal)).rejects.toThrow('Invalid connector account response.')
    }
  })
})
