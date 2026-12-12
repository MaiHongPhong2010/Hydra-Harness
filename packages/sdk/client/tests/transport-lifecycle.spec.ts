import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { afterEach, expect, it, vi } from 'vitest'
import { HarnessClient } from '../src/client.ts'

vi.mock('node:child_process', async (importOriginal) => {
  const actual = await importOriginal<typeof import('node:child_process')>()
  return { ...actual, spawn: vi.fn(actual.spawn) }
})

const clients: HarnessClient[] = []
afterEach(async () => {
  for (const client of clients.splice(0)) await client.close()
  vi.restoreAllMocks()
  vi.mocked(spawn).mockClear()
})

function runtime(onUserQuestion?: ConstructorParameters<typeof HarnessClient>[0]['onUserQuestion']) {
  const client = new HarnessClient({ command: process.execPath,
    args: [fileURLToPath(new URL('./fake-runtime.ts', import.meta.url))],
    ...onUserQuestion === undefined ? {} : { onUserQuestion },
  })
  clients.push(client)
  client.start()
  const child = vi.mocked(spawn).mock.results.at(-1)?.value as ReturnType<typeof spawn> | undefined
  if (child?.stdout === null || child?.stdin === null || child === undefined) throw new Error('Expected runtime pipes')
  return { client, child, stdout: child.stdout, stdin: child.stdin }
}

it('aborts an outstanding user question when the runtime output pipe fails', async () => {
  const entered = Promise.withResolvers<AbortSignal>()
  const { client, stdout } = runtime(async (_question, { signal }) => {
    entered.resolve(signal)
    return new Promise(() => {})
  })
  await client.initialize({ cwd: process.cwd() })
  stdout.emit('data', Buffer.from(JSON.stringify({ jsonrpc: '2.0', id: 'pipe-question', method: 'user-question/ask',
    params: { sessionId: 'session', requestId: 'question', questions: [{ id: 'q', question: 'Continue?' }] },
  }) + '\n'))
  const signal = await entered.promise
  const failure = new Error('Runtime output pipe failed')
  stdout.emit('error', failure)
  expect(signal.aborted).toBe(true)
  expect(signal.reason).toBe(failure)
})

it('rejects a runtime request received after shutdown begins without invoking the application handler', async () => {
  const { client, stdout, stdin } = runtime()
  await client.initialize({ cwd: process.cwd() })
  const application = vi.fn(async () => ({ accepted: true }))
  client.onRequest(application)
  const writes = vi.spyOn(stdin, 'write')
  const closing = client.close()
  stdout.emit('data', Buffer.from(JSON.stringify({ jsonrpc: '2.0', id: 'late-runtime-request',
    method: 'runtime.action', params: {},
  }) + '\n'))
  await vi.waitFor(() => {
    const responses = writes.mock.calls.map(call => JSON.parse(String(call[0])) as {
      id?: string
      error?: { message: string }
    })
    expect(responses.find(frame => frame.id === 'late-runtime-request')?.error?.message)
      .toContain('SDK client cannot answer a runtime request after closure')
  })
  expect(application).not.toHaveBeenCalled()
  await closing
})
