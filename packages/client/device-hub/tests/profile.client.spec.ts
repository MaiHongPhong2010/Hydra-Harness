// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { browserProfileKey } from '../src/profile.ts'

afterEach(() => { vi.unstubAllGlobals() })

const existing = '550e8400-e29b-41d4-a716-446655440000'
const created = '550e8400-e29b-41d4-a716-446655440001'

function storage(options: {
  value?: unknown
  openError?: Error | null
  transactionError?: Error | null
  abortOpen?: AbortController
  abortTransaction?: AbortController
} = {}) {
  const close = vi.fn()
  const put = vi.fn()
  let get!: { result: unknown; onsuccess?: () => void }
  const transaction = {
    error: options.transactionError,
    oncomplete: undefined as (() => void) | undefined,
    onabort: undefined as (() => void) | undefined,
    onerror: undefined as (() => void) | undefined,
    objectStore: vi.fn(() => ({ get: vi.fn(() => {
      get = { result: options.value }
      queueMicrotask(() => {
        if ('transactionError' in options) transaction.onerror?.()
        else { get.onsuccess?.(); transaction.oncomplete?.() }
      })
      return get
    }), put })),
    abort: vi.fn(() => { transaction.onabort?.() }),
  }
  const database = {
    close, createObjectStore: vi.fn(), onversionchange: undefined as (() => void) | undefined,
    transaction: vi.fn(() => { options.abortTransaction?.abort(); return transaction }),
  }
  const request = {
    result: database, error: options.openError,
    onerror: undefined as (() => void) | undefined,
    onupgradeneeded: undefined as (() => void) | undefined,
    onsuccess: undefined as (() => void) | undefined,
  }
  vi.stubGlobal('crypto', { randomUUID: vi.fn(() => created) })
  vi.stubGlobal('indexedDB', { open: vi.fn(() => {
    options.abortOpen?.abort()
    queueMicrotask(() => {
      if ('openError' in options) request.onerror?.()
      else { request.onupgradeneeded?.(); request.onsuccess?.() }
    })
    return request
  }) })
  return { database, transaction, close, put }
}

it.each([existing, 'invalid', undefined, 3])('shares an existing UUID or transactionally replaces invalid storage %s', async (value) => {
  const fixture = storage({ value })
  const key = await browserProfileKey(new AbortController().signal)
  expect(key).toBe(value === existing ? existing : created)
  expect(fixture.database.createObjectStore).toHaveBeenCalledWith('identity')
  expect(fixture.database.transaction).toHaveBeenCalledWith('identity', 'readwrite')
  expect(fixture.close).toHaveBeenCalledOnce()
  if (value === existing) expect(fixture.put).not.toHaveBeenCalled()
  else expect(fixture.put).toHaveBeenCalledWith(created, 'browser-profile')
  fixture.database.onversionchange?.()
  expect(fixture.close).toHaveBeenCalledTimes(2)
})

it.each([null, new Error('storage denied')])('returns no identity after database open failure %s', async (openError) => {
  const fixture = storage({ openError })
  expect(await browserProfileKey(new AbortController().signal)).toBeUndefined()
  expect(fixture.close).not.toHaveBeenCalled()
})

it.each([null, new Error('transaction denied')])('closes the database after transaction failure %s', async (transactionError) => {
  const fixture = storage({ transactionError })
  expect(await browserProfileKey(new AbortController().signal)).toBeUndefined()
  expect(fixture.close).toHaveBeenCalledOnce()
})

it('cancels an open request and closes a database delivered after cancellation', async () => {
  const controller = new AbortController()
  const fixture = storage({ abortOpen: controller })
  expect(await browserProfileKey(controller.signal)).toBeUndefined()
  expect(fixture.close).toHaveBeenCalledOnce()
})

it('aborts a transaction when cancellation happens as it is acquired', async () => {
  const controller = new AbortController()
  const fixture = storage({ abortTransaction: controller })
  expect(await browserProfileKey(controller.signal)).toBeUndefined()
  expect(fixture.transaction.abort).toHaveBeenCalledOnce()
  expect(fixture.close).toHaveBeenCalledOnce()
})

it('does not access browser storage when identity or storage APIs are unavailable', async () => {
  storage()
  vi.stubGlobal('crypto', undefined)
  expect(await browserProfileKey(new AbortController().signal)).toBeUndefined()
  vi.stubGlobal('crypto', {})
  expect(await browserProfileKey(new AbortController().signal)).toBeUndefined()
})
