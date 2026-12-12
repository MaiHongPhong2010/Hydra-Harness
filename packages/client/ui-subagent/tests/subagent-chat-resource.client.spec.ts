import { describe, expect, it, vi } from 'vitest'
import {
  createSnapshotStore, type ConversationSnapshot, type ISessions, type SessionFace,
  type SessionId, type SessionReference, type SubagentAddress,
} from '@hydraharness/harness-client-runtime/client'
import {
  parseSubagentChatAddress, subagentChatAddress, subagentChatResourceProvider,
} from '../src/client/subagent-chat-resource.ts'

const address: SubagentAddress = {
  parentSessionId: 'parent' as SessionId, childSessionId: 'child' as SessionId, mode: 'continuable',
}

function bench(resourceAddress = subagentChatAddress(address)) {
  const store = createSnapshotStore({ openState: 'loading', removed: false } as ConversationSnapshot)
  const release = vi.fn()
  const reference: SessionReference = {
    sessionId: address.childSessionId, session: store as unknown as SessionFace, release,
  }
  const retain = vi.fn(() => reference)
  const refreshSubagents = vi.fn(async () => {})
  const sessions = { retain, refreshSubagents } as unknown as ISessions
  const controller = new AbortController()
  const stream = subagentChatResourceProvider(sessions).open(resourceAddress, controller)
    [Symbol.asyncIterator]()
  return { store, release, retain, refreshSubagents, controller, stream }
}

describe('subagentchat resources', () => {
  it('preserves encoded parent and child identities and rejects ambiguous scope', () => {
    const special = { ...address, parentSessionId: 'parent + ?' as SessionId, childSessionId: 'child/%' as SessionId }
    expect(parseSubagentChatAddress(subagentChatAddress(special))).toEqual(special)
    expect(parseSubagentChatAddress('dsh-resource://subagentchat/session/root')).toBe('root')
    for (const invalid of [
      'not a URL',
      'https://subagentchat/session/child',
      'dsh-resource://other/session/child',
      'dsh-resource://:password@subagentchat/session/child',
      'dsh-resource://subagentchat:4/session/child',
      'dsh-resource://subagentchat/session/%20',
      'dsh-resource://subagentchat/session/%00',
      'dsh-resource://subagentchat/session/child?parent=%00&mode=continuable',
      'dsh-resource://subagentchat/session/child?parent=&mode=continuable',
      'dsh-resource://subagentchat/session/child?parent=parent',
      'dsh-resource://subagentchat/session/child?parent=parent&mode=continuable&parent=other',
      'dsh-resource://subagentchat/session/child?parent=parent&mode=continuable&extra=x',
      'dsh-resource://subagentchat/session/child?parent=child&mode=continuable',
      'dsh-resource://subagentchat/session/child?parent=parent&mode=unknown',
      'dsh-resource://user@subagentchat/session/child',
      'dsh-resource://subagentchat/session/child#other',
      'dsh-resource://subagentchat/session/%ZZ',
      'dsh-resource://subagentchat/session/child/other',
    ]) expect(parseSubagentChatAddress(invalid)).toBeUndefined()
  })

  it('rejects malformed resource addresses before consulting the catalog', async () => {
    const b = bench('invalid resource')
    expect((await b.stream.next()).value).toMatchObject({ ok: false, error: { code: 'gateway/bad-request' } })
    expect((await b.stream.next()).done).toBe(true)
    expect(b.retain).not.toHaveBeenCalled()
    expect(b.refreshSubagents).not.toHaveBeenCalled()
  })

  it('does not consult the catalog or retain a session after an initial abort', async () => {
    const b = bench()
    b.controller.abort()
    expect((await b.stream.next()).done).toBe(true)
    expect(b.retain).not.toHaveBeenCalled()
    expect(b.refreshSubagents).not.toHaveBeenCalled()
  })

  it('serves a listed session directly and coalesces unchanged resource state', async () => {
    const b = bench('dsh-resource://subagentchat/session/listed')
    expect((await b.stream.next()).value).toMatchObject({ ok: true })
    expect(b.refreshSubagents).not.toHaveBeenCalled()
    expect(b.retain).toHaveBeenCalledWith('listed', { signal: b.controller.signal })
    b.store.set({ ...b.store.getSnapshot(), openState: 'open' })
    const next = b.stream.next()
    await Promise.resolve()
    b.store.set({ ...b.store.getSnapshot(), removed: true })
    expect((await next).value).toMatchObject({ ok: false })
    b.controller.abort()
    expect((await b.stream.next()).done).toBe(true)
    expect(b.release).toHaveBeenCalledOnce()
  })

  it('silences a failed retain canceled during the retain operation', async () => {
    const b = bench()
    b.retain.mockImplementation(() => {
      b.controller.abort()
      throw new Error('cancelled retain')
    })
    expect((await b.stream.next()).done).toBe(true)
    expect(b.release).not.toHaveBeenCalled()
  })

  it('holds the exact child, publishes failure and recovery, and releases on cancellation', async () => {
    const b = bench()
    expect((await b.stream.next()).value).toMatchObject({ ok: true, value: { sessionId: 'child' } })
    expect(b.refreshSubagents).toHaveBeenCalledWith(address.parentSessionId)
    expect(b.retain).toHaveBeenCalledWith(address, { signal: b.controller.signal })
    const failed = b.stream.next()
    b.store.set({ ...b.store.getSnapshot(), openState: 'error', openError: { code: 'internal', message: 'secret' } } as never)
    expect((await failed).value).toEqual({ ok: false, error: {
      code: 'gateway/not-found', message: 'Conversation is unavailable.', details: {},
    } })
    const recovered = b.stream.next()
    b.store.set({ ...b.store.getSnapshot(), openState: 'open' })
    expect((await recovered).value).toMatchObject({ ok: true, value: { sessionId: 'child' } })
    const stopped = b.stream.next()
    b.controller.abort()
    expect((await stopped).done).toBe(true)
    expect(b.release).toHaveBeenCalledTimes(1)
  })

  it('cannot retain after cancellation while an exact-parent catalog is loading', async () => {
    let finish!: () => void
    const catalog = new Promise<void>((resolve) => { finish = resolve })
    const b = bench()
    b.refreshSubagents.mockImplementation(() => catalog)
    const result = b.stream.next()
    b.controller.abort()
    finish()
    expect((await result).done).toBe(true)
    expect(b.retain).not.toHaveBeenCalled()
  })

  it('reports unavailable catalog children without falling back to a listed session', async () => {
    const b = bench()
    b.retain.mockImplementation(() => { throw new Error('wrong parent') })
    expect((await b.stream.next()).value).toMatchObject({ ok: false, error: { code: 'gateway/not-found' } })
    expect(b.retain).toHaveBeenCalledTimes(1)
    expect(b.release).not.toHaveBeenCalled()
  })
})
