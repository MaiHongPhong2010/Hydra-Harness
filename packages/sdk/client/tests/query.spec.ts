import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { afterEach, expect, it, vi } from 'vitest'
import { HarnessClient, HydraHarness, JsonRpcResponseError, SdkProtocolError, type HarnessNotification } from '../src/index.ts'

const runtime = fileURLToPath(new URL('./fake-runtime.ts', import.meta.url))
const cleanups: (() => Promise<void>)[] = []
afterEach(async () => {
  vi.restoreAllMocks()
  for (const close of cleanups.splice(0)) await close()
})

function harness(env: Record<string, string> = {}): HydraHarness {
  const value = new HydraHarness({ launch: { command: process.execPath, args: [runtime], env: { ...process.env, ...env } } })
  cleanups.push(() => value.close())
  return value
}

it('retains only explicitly true sessionQuery capability and clears it on later initialization', async () => {
  const client = new HarnessClient({ command: process.execPath })
  const request = vi.spyOn(client, 'request')
  for (const enabled of [true, false, 'true', undefined]) {
    request.mockResolvedValueOnce({ serverInfo: { name: 'any-runtime', version: '1' }, capabilities: { sessionQuery: enabled } })
    const result = await client.initialize({ cwd: process.cwd(), capabilities: { sessionQuery: true } })
    expect(client.supportsSessionQuery).toBe(enabled === true)
    expect(result.capabilities).toEqual(enabled === true ? { sessionQuery: true } : undefined)
  }
})

it.each([false, true])('captures instant command completion before/after acknowledgment (after=%s)', async (after) => {
  const client = harness({ FAKE_SESSION_QUERY: '1', ...(after ? { FAKE_QUERY_AFTER_ACK: '1' } : {}) })
  const seen: HarnessNotification[] = []
  const result = await client.run('/permission', { sessionId: 'commands', onNotification: frame => seen.push(frame) })
  expect(result.finalResponse).toBe('native command answer')
  expect(result.finishReason).toBe('completed')
  expect(result.events.map(event => event.type)).toEqual(['command/run', 'command/done'])
  expect(result.notifications).toEqual(seen)
  expect(result.notifications[0]?.method).toBe('session.event')
  expect(result.notifications.filter(frame => frame.method === 'session.query.completed').map(frame => frame.params.finalResponse))
    .toEqual(['unrelated during', 'native command answer'])
})

it('returns native command errors through the matching completion', async () => {
  const result = await harness({ FAKE_SESSION_QUERY: '1' }).run('/error')
  expect(result.finishReason).toBe('error')
  expect(result.finalResponse).toBe('command refused')
})

it.each(['missing-done', 'missing-text', 'missing-reason'])('rejects unordered or incomplete native command completion (%s)', async (failure) => {
  await expect(harness({ FAKE_SESSION_QUERY: '1', FAKE_QUERY_BAD_COMPLETION: failure }).run('/permission'))
    .rejects.toThrow('session.query.completed carried no ordered command result')
})

it.each(['null', '{}', '{"reason":{}}'])('leaves the finish reason absent when the runtime provides no typed reason (%s)', async (data) => {
  const result = await harness({ FAKE_TURN_END_DATA: data }).run('hello')
  expect(result.finalResponse).toBe('hello from fake runtime')
  expect(result.finishReason).toBeNull()
})

it('normalizes an absent command response while retaining its source event and requested time zone', async () => {
  const client = new HarnessClient({ command: process.execPath })
  const request = vi.spyOn(client, 'request').mockResolvedValueOnce({
    kind: 'command', execution: { commandId: 'permission-1', result: { kind: 'success', text: null, sourceEventSeq: 0 } },
  })
  expect(await client.query('session', [{ type: 'text', text: '/permission' }], { timeZone: 'UTC' })).toEqual({
    kind: 'command', execution: { commandId: 'permission-1', result: { kind: 'success', sourceEventSeq: 0 } },
  })
  expect(request).toHaveBeenCalledWith('session/query', {
    sessionId: 'session', contentBlocks: [{ type: 'text', text: '/permission' }], timeZone: 'UTC',
  })
})

it('keeps closure terminal when initialization is still pending', async () => {
  const value = harness({ FAKE_HANG_INIT: '1' })
  const original = value.client
  const started = value.start().then(() => undefined, (error: unknown) => error)
  await value.close()
  expect(await started).toBeInstanceOf(Error)
  expect(value.client).toBe(original)
  await expect(value.start()).rejects.toThrow('closed')
})

it('keeps negotiated ordinary input receipt-to-idle behavior and exposes its last turn reason', async () => {
  const result = await harness({ FAKE_SESSION_QUERY: '1', FAKE_REASON_KIND: 'max-tokens', FAKE_TEXT: 'partial answer' }).run('ordinary input')
  expect(result.finalResponse).toBe('partial answer')
  expect(result.finishReason).toBe('max-tokens')
  expect(result.events[0]?.type).toBe('agent/inbox/spliced')
  expect(result.notifications.at(-1)?.params.status).toBe('idle')
})

it('uses legacy prompt behavior when the runtime omits query capability', async () => {
  const result = await harness({ FAKE_TEXT: 'legacy model answer' }).run('/permission')
  expect(result.finalResponse).toBe('legacy model answer')
  expect(result.events[0]?.type).toBe('agent/inbox/spliced')
  expect(result.finishReason).toBe('completed')
})

it('never retries a rejected negotiated query as a prompt', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'hydra-sdk-query-'))
  cleanups.push(() => rm(directory, { recursive: true, force: true }))
  const record = join(directory, 'methods.txt')
  const client = harness({ FAKE_SESSION_QUERY: '1', FAKE_QUERY_ERROR: '1', FAKE_RECORD_METHODS: record })
  await expect(client.run('/permission')).rejects.toBeInstanceOf(JsonRpcResponseError)
  await client.close()
  expect((await readFile(record, 'utf8')).trim().split('\n')).toEqual(['initialize', 'session/query', 'shutdown'])
})

it('rejects malformed command receipts instead of returning untyped command output', async () => {
  const client = new HarnessClient({ command: process.execPath })
  const send = vi.spyOn(client, 'request')
  for (const value of [
    { kind: 'command', execution: { commandId: '', result: { kind: 'success' } } },
    { kind: 'command', execution: { commandId: 'id', result: { kind: 'error' } } },
    { kind: 'command', execution: { commandId: 'id', result: { kind: 'success', sourceEventSeq: -1 } } },
    { kind: 'prompt' },
  ]) {
    send.mockResolvedValueOnce(value)
    await expect(client.query('session', [{ type: 'text', text: '/permission' }])).rejects.toBeInstanceOf(SdkProtocolError)
  }
})
