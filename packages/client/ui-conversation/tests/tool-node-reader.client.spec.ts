import { describe, expect, it } from 'vitest'
import type {
  ChatConversationViewNode, ConversationSnapshot, RunningToolCall, SessionId, ToolCallBlock,
} from '@hydraharness/harness-client-runtime/client'
import { conversationContextKey, EMPTY_CHAT_SNAPSHOT, EMPTY_CONVERSATION_VIEWS } from '@hydraharness/harness-client-runtime/client'
import { findToolCall, rootToolCall } from '../src/client/skeleton/tool-node-reader.ts'

function call(callId: string, subCalls: readonly ToolCallBlock[] = []): RunningToolCall {
  return { callId, name: 'read', argsRaw: '{}', turn: 1, step: 1, time: 1000, callView: null, subCalls }
}

function tool(kind: 'tool-call' | 'media-generation', root: ToolCallBlock): ChatConversationViewNode {
  return { key: conversationContextKey('tool-call', root.callId), id: root.callId, target: 'chat', kind,
    location: { kind: 'session' }, anchorSeq: 1, visibility: 'visible', data: { root } }
}

function snapshot(nodes: readonly ChatConversationViewNode[]): ConversationSnapshot {
  return {
    sessionId: 'reader-session' as SessionId, views: EMPTY_CONVERSATION_VIEWS,
    chat: { ...EMPTY_CHAT_SNAPSHOT, order: nodes.map(node => node.key),
      nodes: { get: key => nodes.find(node => node.key === key), values: () => nodes } },
    nodes: [], turnTimings: new Map(), turnEnds: new Map(), partial: null, runningCalls: [], pending: [], queue: [],
    running: false, composerPhase: 'active', removed: false, openState: 'open', openError: null,
    hasMore: false, loadingOlder: false, promptError: null, blank: false, subagent: null, lastAgentError: null,
  }
}

describe('loaded tool lifecycle lookup', () => {
  it('reads ordinary and media roots by their context key and leaves an absent root unresolved', () => {
    const ordinary = call('ordinary')
    const media = call('media')
    const current = snapshot([tool('tool-call', ordinary), tool('media-generation', media)])
    expect(rootToolCall(current, 'ordinary')).toBe(ordinary)
    expect(rootToolCall(current, 'media')).toBe(media)
    expect(rootToolCall(current, 'not-loaded')).toBeUndefined()
  })

  it('searches later roots and nested children while skipping message nodes', () => {
    const leaf = call('nested')
    const first = call('first', [call('unrelated')])
    const second = call('second', [call('sibling'), call('parent', [leaf])])
    const message: ChatConversationViewNode = { key: 'user', id: 'user', target: 'chat', kind: 'user',
      location: { kind: 'session' }, anchorSeq: 0, visibility: 'visible',
      data: { content: [{ type: 'text', text: 'Read the notes.' }] } }
    const current = snapshot([message, tool('tool-call', first), tool('media-generation', second)])
    expect(findToolCall(current, 'first')).toBe(first)
    expect(findToolCall(current, 'second')).toBe(second)
    expect(findToolCall(current, 'nested')).toBe(leaf)
    expect(findToolCall(current, 'not-loaded')).toBeUndefined()
    expect(findToolCall(snapshot([]), 'not-loaded')).toBeUndefined()
  })
})
