/** Scripted runtime peer for reverse requests and their cancellation lifecycle. */
import { createInterface } from 'node:readline'

type Frame = { id?: string | number; method?: string; params?: Record<string, unknown>; result?: unknown; error?: unknown }
let serial = 0
let initialized: Record<string, unknown> = {}
const pending = new Map<string, string | number>()
const responses: Record<string, number> = {}
const send = (value: object): void => { process.stdout.write(`${JSON.stringify(value)}\n`) }
createInterface({ input: process.stdin }).on('line', (line) => {
  const frame = JSON.parse(line) as Frame
  if (frame.id === undefined) return
  if (frame.method === undefined) {
    const key = String(frame.id)
    responses[key] = (responses[key] ?? 0) + 1
    const id = pending.get(key)
    if (id !== undefined) {
      pending.delete(key)
      send({ jsonrpc: '2.0', id, ...frame.error === undefined ? { result: frame.result } : { error: frame.error } })
    }
    return
  }
  const result = (value: unknown): void => { send({ jsonrpc: '2.0', id: frame.id, result: value }) }
  switch (frame.method) {
    case 'initialize':
      initialized = frame.params ?? {}
      result({ serverInfo: { name: 'questions-fixture', version: '1' }, capabilities: { sessionQuery: true } })
      return
    case 'test.initialized': result(initialized); return
    case 'test.responses': result(responses); return
    case 'test.ask':
    case 'test.generic': {
      const id = `server-${++serial}`
      pending.set(id, frame.id)
      send({ jsonrpc: '2.0', id, method: frame.method === 'test.ask' ? 'user-question/ask' : 'test.additional', params: frame.params })
      return
    }
    case 'test.cancel':
      send({ jsonrpc: '2.0', method: 'user-question.cancelled', params: frame.params })
      result({})
      return
    case 'test.exit':
    case 'shutdown':
      result({})
      setImmediate(() => process.exit(0))
      return
    default: throw new Error(`unknown test request ${frame.method}`)
  }
})
