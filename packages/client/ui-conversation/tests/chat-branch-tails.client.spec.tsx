// @vitest-environment jsdom
// Remaining chat branch tails: MessageItem context/unknown arms,
// user IconActions, StatsLine no-cache join,
// AssistantMarkdown single-line reasoning. (Tool-row dispatch tails live
// with the keyed-slot machinery specs since the tool ring dissolved into
// renderSlot.)

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { bindSnapshotSelector, useEmptyResource } from '@hydraharness/harness-client-test-runtime'
import { makeTranslate } from '@hydraharness/harness-client-test-runtime'
import { en as commonEn } from '@hydraharness/harness-client-locale/src/locales/en.ts'
import type {
  ChatConversationViewNode, ConversationNode, SessionId, SessionListState,
} from '@hydraharness/harness-client-runtime/client'
import type { ChatNodeViewProps } from '../src/client/contract/slots.ts'
import {
  formatMessageClock, msUntilNextLocalMidnight, startOfLocalDay,
} from '../src/client/chat/message-chrome.ts'
import {
  CompactionNodeView, ContextMessageNodeView, RetryNodeView, UnknownNodeView,
  UserMessageNodeView,
} from '../src/client/chat/MessageItem.tsx'
import { AssistantMarkdown, type AssistantMarkdownProps } from '../src/client/chat/AssistantMarkdown.tsx'
import { StatsLine, type StatsLineProps } from '../src/client/chat/StatsLine.tsx'
import { en } from '../src/client/locales.ts'
import { chatSnapshotFixture } from './chat-snapshot-fixture.client.ts'

/** jsdom has no ResizeObserver; StatsLine watches its row for ellipsis truncation through one. */
class ResizeObserverStub {
  observe(): void {}
  unobserve(): void {}
  disconnect(): void {}
}

beforeEach(() => { vi.stubGlobal('ResizeObserver', ResizeObserverStub) })
afterEach(() => {
  cleanup()
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

// Mirrors the real lookup chain (conversation namespace, then common).
const t: ChatNodeViewProps['t'] = makeTranslate(en, commonEn)
const renderMessageImages: AssistantMarkdownProps['renderMessageImages'] = () => null
const RETRY_ID = 'retry-fixture' as Extract<ConversationNode, { kind: 'model-retry' }>['retryId']

interface MessageItemProps {
  readonly node: ConversationNode
  readonly t: ChatNodeViewProps['t']
  readonly referenceLabels?: readonly string[]
  readonly editMessage?: (node: import('@hydraharness/harness-client-runtime/client').UserMessageNode, text: string) => Promise<void>
}

/** Legacy-node fixture adapter for the independently registered renderers. */
function MessageItem({ node, t: translate, referenceLabels, editMessage }: MessageItemProps) {
  const kind = node.kind === 'assistant' ? 'assistant-step' : node.kind
  const viewNode: ChatConversationViewNode = {
    key: `fixture:${node.kind}:${node.seq}`,
    kind,
    id: String(node.seq),
    target: 'chat',
    anchorSeq: node.seq,
    location: { kind: 'session' },
    visibility: 'visible',
    data: node.kind === 'model-retry'
      ? { attempts: [node], current: node }
      : (node.kind === 'user' || node.kind === 'steering') && referenceLabels !== undefined
        ? { ...node, referenceLabels }
        : node,
  }
  const props = {
    node: viewNode, t: translate, renderMessageImages, useProjection: () => undefined, useTurnData: () => undefined,
    sessionId: 's1' as SessionId,
    useSession: () => { throw new Error('unexpected session lookup') },
    useSessions: () => { throw new Error('unexpected session-list lookup') },
    useWorkspaces: () => { throw new Error('unexpected workspace lookup') },
    useInput: () => { throw new Error('unexpected input lookup') },
    useResource: useEmptyResource,
    inputActions: {
      setDraft: vi.fn(), insertQuote: () => false as const, addImages: () => true,
      removeImage: vi.fn(), pruneImages: vi.fn(), submit: vi.fn(),
    },
    loadMedia: vi.fn(() => Promise.reject(new Error('unexpected media request'))),
    openFile: vi.fn(), inspectCall: vi.fn(), forkAt: vi.fn(), fileMentions: () => undefined,
  } as ChatNodeViewProps
  switch (node.kind) {
    case 'user':
    case 'steering':
      return <UserMessageNodeView {...props as ChatNodeViewProps<'user' | 'steering'>}
        {...editMessage === undefined ? {} : { editMessage }} />
    case 'context':
      return <ContextMessageNodeView {...props as ChatNodeViewProps<'context'>} />
    case 'compaction':
      return <CompactionNodeView {...props as ChatNodeViewProps<'compaction'>} />
    case 'model-retry':
      return <RetryNodeView {...props as ChatNodeViewProps<'model-retry'>} />
    case 'unknown':
      return <UnknownNodeView {...props as ChatNodeViewProps<'unknown'>} />
    default:
      throw new Error(`unsupported MessageItem fixture kind: ${node.kind}`)
  }
}

describe('MessageItem arms', () => {
  it('lists versions without navigating until a version is selected', async () => {
    const original = { id: 'original' as SessionId, displayTitle: 'Chat', updatedAt: 0, blank: false, running: false }
    const first = { ...original, id: 'first' as SessionId, revision: {
      sessionId: 'first' as SessionId, conversationId: original.id, previousSessionId: original.id, turn: 1, createdAt: 1,
    } }
    const latest = { ...first, id: 'latest' as SessionId, revision: {
      ...first.revision, sessionId: 'latest' as SessionId, previousSessionId: first.id, turn: 2, createdAt: 2,
    } }
    const list: SessionListState = { ids: [original.id, first.id, latest.id],
      byId: { [original.id]: original, [first.id]: first, [latest.id]: latest }, current: latest.id,
      phase: 'ready', subagentsByParent: {}, jobsBySession: {}, currentAddress: undefined }
    const useSessions = bindSnapshotSelector({ getSnapshot: () => list, subscribe: () => () => {} })
    const node: ChatNodeViewProps<'user'>['node'] = {
      key: 'user:1', kind: 'user', id: '1', target: 'chat', anchorSeq: 1, visibility: 'visible',
      location: { kind: 'turn', turn: { turn: 1, start: undefined, end: undefined, status: 'closed', steps: [],
        data: { get: () => undefined } } },
      data: { kind: 'user', seq: 1, time: 1_000, content: [{ type: 'text', text: 'revised prompt' }], source: null },
    }
    const openVersion = vi.fn()
    const props = { node, sessionId: latest.id, useSessions, t, renderMessageImages } as ChatNodeViewProps<'user'>
    const view = render(<UserMessageNodeView {...props} openVersion={openVersion} />)
    fireEvent.click(view.getByRole('button', { name: 'See versions' }))
    expect(openVersion).not.toHaveBeenCalled()
    expect((view.getByRole('button', { name: 'Next version' }) as HTMLButtonElement).disabled).toBe(true)
    expect(view.getByRole('menuitem', { name: /Version 3.*Latest.*Viewing.*Prompt 2.*From version 2/ })).toBeTruthy()
    await waitFor(() => { expect(document.activeElement).toBe(view.getByRole('menuitem', { name: /Version 3/ })) })
    fireEvent.keyDown(document.activeElement!, { key: 'Home' })
    expect(document.activeElement).toBe(view.getByRole('menuitem', { name: /Version 1/ }))
    fireEvent.click(view.getByRole('menuitem', { name: /Version 1.*Original conversation/ }))
    await waitFor(() => { expect(openVersion).toHaveBeenLastCalledWith(original.id) })
    view.rerender(<UserMessageNodeView {...props} sessionId={original.id} openVersion={openVersion} />)
    fireEvent.click(view.getByRole('button', { name: 'See versions' }))
    expect(view.getByRole('menuitem', { name: /Version 1.*Viewing.*Original conversation/ })).toBeTruthy()
    expect(view.getByRole('menuitem', { name: /Version 3.*Latest/ }).textContent).not.toContain('Viewing')
    expect((view.getByRole('button', { name: 'Previous version' }) as HTMLButtonElement).disabled).toBe(true)
    fireEvent.click(view.getByRole('menuitem', { name: /Version 2.*Prompt 1/ }))
    await waitFor(() => { expect(openVersion).toHaveBeenLastCalledWith(first.id) })
    fireEvent.click(view.getByRole('button', { name: 'Next version' }))
    await waitFor(() => { expect(openVersion).toHaveBeenLastCalledWith(first.id) })
    view.rerender(<UserMessageNodeView {...props} openVersion={openVersion} />)
    fireEvent.click(view.getByRole('button', { name: 'Previous version' }))
    await waitFor(() => { expect(openVersion).toHaveBeenLastCalledWith(first.id) })
  })

  it('shows See versions only on the user prompt whose turn was revised', () => {
    const original = { id: 'original' as SessionId, displayTitle: 'Chat', updatedAt: 0, blank: false, running: false }
    const edited = { ...original, id: 'edited' as SessionId, revision: {
      sessionId: 'edited' as SessionId, conversationId: original.id, previousSessionId: original.id, turn: 1, createdAt: 1,
    } }
    const list: SessionListState = { ids: [original.id, edited.id],
      byId: { [original.id]: original, [edited.id]: edited }, current: edited.id,
      phase: 'ready', subagentsByParent: {}, jobsBySession: {}, currentAddress: undefined }
    const useSessions = bindSnapshotSelector({ getSnapshot: () => list, subscribe: () => () => {} })
    const userAt = (turn: number): ChatNodeViewProps<'user'>['node'] => ({
      key: `user:${turn}`, kind: 'user', id: String(turn), target: 'chat', anchorSeq: turn, visibility: 'visible',
      location: { kind: 'turn', turn: { turn, start: undefined, end: undefined, status: 'closed', steps: [],
        data: { get: () => undefined } } },
      data: { kind: 'user', seq: turn, time: 1_000, content: [{ type: 'text', text: `prompt ${turn}` }], source: null },
    })
    const openVersion = vi.fn()
    const editMessage = async (): Promise<void> => {}
    const props = { node: userAt(1), sessionId: edited.id, useSessions, t, renderMessageImages } as ChatNodeViewProps<'user'>
    const revised = render(<UserMessageNodeView {...props} openVersion={openVersion} editMessage={editMessage} />)
    expect(revised.getByRole('button', { name: 'See versions' })).toBeTruthy()
    expect(revised.getByRole('button', { name: 'Edit' })).toBeTruthy()
    revised.unmount()
    const later = render(<UserMessageNodeView {...props} node={userAt(2)} openVersion={openVersion} editMessage={editMessage} />)
    expect(later.queryByRole('button', { name: 'See versions' })).toBeNull()
    expect(later.getByRole('button', { name: 'Edit' })).toBeTruthy()
  })

  it('edits inline, cancels drafts, rejects blank text, and retains a failed submission for retry', async () => {
    const editMessage = vi.fn().mockRejectedValueOnce(new Error('offline')).mockResolvedValue(undefined)
    const node = { kind: 'user' as const, seq: 1, time: 1_000,
      content: [{ type: 'text' as const, text: 'original prompt' }], source: null }
    const view = render(<MessageItem t={t} node={node} editMessage={editMessage} />)
    fireEvent.click(view.getByRole('button', { name: 'Edit' }))
    expect((view.getByRole('button', { name: 'Save & resend' }) as HTMLButtonElement).disabled).toBe(false)
    expect(document.activeElement).toBe(view.getByRole('textbox'))
    expect((view.getByRole('textbox', { name: 'Edit prompt' }) as HTMLTextAreaElement).value).toBe('original prompt')
    fireEvent.change(view.getByRole('textbox'), { target: { value: 'discard me' } })
    fireEvent.click(view.getByRole('button', { name: 'Cancel' }))
    expect(document.activeElement).toBe(view.getByRole('button', { name: 'Edit' }))
    expect(view.getByText('original prompt')).toBeTruthy()
    expect(editMessage).not.toHaveBeenCalled()
    fireEvent.click(view.getByRole('button', { name: 'Edit' }))
    fireEvent.change(view.getByRole('textbox'), { target: { value: '  ' } })
    expect((view.getByRole('button', { name: 'Save & resend' }) as HTMLButtonElement).disabled).toBe(true)
    fireEvent.change(view.getByRole('textbox'), { target: { value: 'revised\nprompt' } })
    await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Save & resend' })) })
    expect(view.getByRole('alert').textContent).toContain('offline')
    expect((view.getByRole('textbox') as HTMLTextAreaElement).value).toBe('revised\nprompt')
    await act(async () => { fireEvent.keyDown(view.getByRole('textbox'), { key: 'Enter', ctrlKey: true }) })
    expect(editMessage).toHaveBeenLastCalledWith(node, 'revised\nprompt', { idempotencyKey: expect.any(String) as unknown })
    expect(editMessage.mock.calls[0]?.[2]).toEqual(editMessage.mock.calls[1]?.[2])
    expect(view.queryByRole('textbox')).toBeNull()
  })

  it.each(['button', 'Enter'])('resends the exact unchanged prompt through %s', async (trigger) => {
    const editMessage = vi.fn().mockResolvedValue(undefined)
    const text = '  Tiếng Việt 🐉\nDòng thứ hai  '
    const node = { kind: 'user' as const, seq: 1, time: 1_000,
      content: [{ type: 'text' as const, text }], source: null }
    const view = render(<MessageItem t={t} node={node} editMessage={editMessage} />)
    fireEvent.click(view.getByRole('button', { name: 'Edit' }))
    await act(async () => {
      if (trigger === 'button') fireEvent.click(view.getByRole('button', { name: 'Save & resend' }))
      else fireEvent.keyDown(view.getByRole('textbox'), { key: 'Enter' })
    })
    expect(editMessage).toHaveBeenCalledExactlyOnceWith(node, text, { idempotencyKey: expect.any(String) as unknown })
    expect(view.queryByRole('textbox')).toBeNull()
  })

  it('retries the prompt directly, locks double clicks, and retains a failed request identity', async () => {
    let finish!: () => void
    const editMessage = vi.fn().mockRejectedValueOnce(new Error('offline'))
      .mockImplementationOnce(() => new Promise<void>((resolve) => { finish = resolve }))
      .mockResolvedValue(undefined)
    const text = '  Tiếng Việt 🐉\nDòng thứ hai  '
    const node = { kind: 'user' as const, seq: 1, time: 1_000,
      content: [{ type: 'text' as const, text }], source: null }
    const view = render(<MessageItem t={t} node={node} editMessage={editMessage} />)
    const retry = view.getByRole('button', { name: 'Retry prompt' })
    await act(async () => { fireEvent.click(retry) })
    expect(view.queryByRole('textbox')).toBeNull()
    expect(view.getByRole('alert').textContent).toBe('Could not resend the prompt: offline')
    fireEvent.click(retry)
    fireEvent.click(retry)
    expect(editMessage).toHaveBeenCalledTimes(2)
    expect((retry as HTMLButtonElement).disabled).toBe(true)
    expect((view.getByRole('button', { name: 'Edit' }) as HTMLButtonElement).disabled).toBe(true)
    expect(view.getByRole('status').textContent).toBe('Resending…')
    expect(editMessage.mock.calls[0]).toEqual(editMessage.mock.calls[1])
    expect(editMessage.mock.calls[0]?.slice(0, 2)).toEqual([node, text])
    await act(async () => { finish() })
    expect(view.queryByRole('alert')).toBeNull()
    expect(view.queryByRole('status')).toBeNull()
    await act(async () => { fireEvent.click(retry) })
    expect(editMessage.mock.calls[2]?.[2]).not.toEqual(editMessage.mock.calls[1]?.[2])
  })

  it('retries image-only prompts and hides retry for unsupported or blank content', async () => {
    const editMessage = vi.fn().mockResolvedValue(undefined)
    const image = { type: 'image' as const, attachment: {
      attachmentId: 'image' as import('@hydraharness/harness-attachment').AttachmentId,
      mediaType: 'image/png' as const, bytes: 1, width: 1, height: 1,
    } }
    const node = { kind: 'user' as const, seq: 1, time: 1_000, content: [image], source: null }
    const view = render(<MessageItem t={t} node={node} editMessage={editMessage} />)
    await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Retry prompt' })) })
    expect(editMessage).toHaveBeenCalledExactlyOnceWith(node, '', { idempotencyKey: expect.any(String) as unknown })
    view.rerender(<MessageItem t={t} node={{ ...node, content: [{ type: 'text', text: '  ' }] }} editMessage={editMessage} />)
    expect(view.queryByRole('button', { name: 'Retry prompt' })).toBeNull()
    view.rerender(<MessageItem t={t} node={{ ...node, content: [{ type: 'reasoning', text: 'unsupported' }] }} editMessage={editMessage} />)
    expect(view.queryByRole('button', { name: 'Retry prompt' })).toBeNull()
    expect(view.queryByRole('button', { name: 'Edit' })).toBeNull()
  })

  it('keeps one submission pending and lets Escape cancel without sending', async () => {
    let finish!: () => void
    const editMessage = vi.fn(() => new Promise<void>((resolve) => { finish = resolve }))
    const view = render(<MessageItem t={t} editMessage={editMessage} node={{
      kind: 'user', seq: 1, time: 1_000, content: [{ type: 'text', text: 'prompt' }], source: null,
    }} />)
    fireEvent.click(view.getByRole('button', { name: 'Edit' }))
    fireEvent.keyDown(view.getByRole('textbox'), { key: 'Escape' })
    expect(view.queryByRole('textbox')).toBeNull()
    expect(editMessage).not.toHaveBeenCalled()
    fireEvent.click(view.getByRole('button', { name: 'Edit' }))
    fireEvent.change(view.getByRole('textbox'), { target: { value: 'revised prompt' } })
    fireEvent.keyDown(view.getByRole('textbox'), { key: 'Enter', ctrlKey: true, keyCode: 229 })
    fireEvent.keyDown(view.getByRole('textbox'), { key: 'Enter', ctrlKey: true, isComposing: true })
    fireEvent.keyDown(view.getByRole('textbox'), { key: 'Enter', ctrlKey: true, shiftKey: true })
    expect(editMessage).not.toHaveBeenCalled()
    fireEvent.click(view.getByRole('button', { name: 'Save & resend' }))
    expect(view.getByRole('button', { name: 'Resending…' })).toBeTruthy()
    fireEvent.keyDown(view.getByRole('textbox'), { key: 'Enter', ctrlKey: true })
    expect(editMessage).toHaveBeenCalledTimes(1)
    expect((view.getByRole('button', { name: 'Cancel' }) as HTMLButtonElement).disabled).toBe(true)
    await act(async () => { finish() })
  })

  it('renders an adjacent session mention as a chip even without trailing whitespace', () => {
    const view = render(
      <MessageItem
        t={t}
        referenceLabels={['Hi']}
        node={{
          kind: 'user',
          seq: 1,
          time: 1_000,
          content: [{ type: 'text', text: '@Hithere' }] as never,
          source: null,
        }}
      />,
    )
    expect(view.container.querySelector('[data-ref-chip="session"]')?.textContent).toBe('Hi')
    expect(view.container.querySelector('[data-ref-chip="session"] svg')).not.toBeNull()
    expect(view.getByText('there')).toBeTruthy()
    expect(view.getByText('Referenced session · Hi')).toBeTruthy()
  })

  it('renders the complete metadata-confirmed multi-word session label', () => {
    const view = render(
      <MessageItem
        t={t}
        referenceLabels={['Research notes']}
        node={{
          kind: 'user',
          seq: 1,
          time: 1_000,
          content: [{ type: 'text', text: '@Research notes what changed?' }] as never,
          source: null,
        }}
      />,
    )
    expect(view.container.querySelector('[data-ref-chip="session"]')?.textContent).toBe('Research notes')
    expect(view.getByText('what changed?')).toBeTruthy()
    expect(view.getByText('Referenced session · Research notes')).toBeTruthy()
  })

  it('renders no-extension paths as files and leaves sentence punctuation outside the reference', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'user',
        seq: 1,
        time: 1_000,
        content: [{ type: 'text', text: 'Read @Dockerfile and @src/README.md, please.' }] as never,
        source: null,
      }} />,
    )
    const files = [...view.container.querySelectorAll('[data-ref-chip="file"]')]
    expect(files.map(file => file.textContent)).toEqual(['Dockerfile', 'README.md'])
    expect(files.every(file => file.querySelector('svg') !== null)).toBe(true)
    expect(view.container.textContent).toContain('README.md, please.')
  })

  it('user bubbles expose clock / copy and neither branch nor edit; copy writes the text', () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    })
    // Same-day clock: construct "today at 14:24" so the label stays `HH:mm`.
    const now = new Date()
    const time = new Date(now.getFullYear(), now.getMonth(), now.getDate(), 14, 24).getTime()
    render(
      <MessageItem t={t} node={{
        kind: 'user', seq: 1, time,
        content: [{ type: 'text', text: 'hello bubble' }] as never,
        source: null,
      }}
      />,
    )
    expect(screen.getByText('14:24')).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Copy' })).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Branch into a new conversation' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Edit' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Copy' }))
    expect(writeText).toHaveBeenCalledWith('hello bubble')
  })

  it('user copy falls back to execCommand when clipboard.writeText is unavailable', () => {
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: undefined,
    })
    const exec = vi.fn().mockReturnValue(true)
    Object.defineProperty(document, 'execCommand', {
      configurable: true,
      value: exec,
    })
    render(
      <MessageItem t={t} node={{
        kind: 'user', seq: 1, time: 1_000,
        content: [{ type: 'text', text: 'fallback body' }] as never,
        source: null,
      }}
      />,
    )
    fireEvent.click(screen.getByRole('button', { name: 'Copy' }))
    expect(exec).toHaveBeenCalledWith('copy')
  })

  it('user copy never claims success when the host rejects the write', async () => {
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: vi.fn().mockRejectedValue(new Error('denied')) },
    })
    render(
      <MessageItem t={t} node={{
        kind: 'user', seq: 1, time: 1_000,
        content: [{ type: 'text', text: 'quiet' }] as never,
        source: null,
      }}
      />,
    )
    fireEvent.click(screen.getByRole('button', { name: 'Copy' }))
    await act(async () => {
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(screen.getByRole('button', { name: 'Copy' })).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Copied' })).toBeNull()
  })

  it('copy swaps to the check success chrome, gates re-clicks, and reverts after a second', async () => {
    vi.useFakeTimers()
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    })
    render(
      <MessageItem t={t} node={{
        kind: 'user', seq: 1, time: 1_000,
        content: [{ type: 'text', text: 'copied body' }] as never,
        source: null,
      }}
      />,
    )
    const copy = screen.getByRole('button', { name: 'Copy' })
    fireEvent.click(copy)
    fireEvent.click(copy)
    expect(writeText).toHaveBeenCalledTimes(1)
    // Two microtask ticks: writeClipboard's own await, then the .then that
    // lands the success chrome.
    await act(async () => {
      await Promise.resolve()
      await Promise.resolve()
    })
    const done = screen.getByRole('button', { name: 'Copied' })
    fireEvent.click(done)
    expect(writeText).toHaveBeenCalledTimes(1)
    act(() => { vi.advanceTimersByTime(1000) })
    expect(screen.getByRole('button', { name: 'Copy' })).toBeTruthy()
  })

  it('clears copy feedback work when the message unmounts', async () => {
    vi.useFakeTimers()
    let finishWrite!: () => void
    const writeText = vi.fn(() => new Promise<void>((resolve) => { finishWrite = resolve }))
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    })
    const view = render(
      <MessageItem t={t} node={{
        kind: 'user', seq: 1, time: 1_000,
        content: [{ type: 'text', text: 'copied body' }] as never,
        source: null,
      }}
      />,
    )
    fireEvent.click(screen.getByRole('button', { name: 'Copy' }))
    view.unmount()
    await act(async () => {
      finishWrite()
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(vi.getTimerCount()).toBe(0)

    const mounted = render(
      <MessageItem t={t} node={{
        kind: 'user', seq: 2, time: 1_000,
        content: [{ type: 'text', text: 'copied body' }] as never,
        source: null,
      }}
      />,
    )
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: vi.fn().mockResolvedValue(undefined) },
    })
    fireEvent.click(screen.getByRole('button', { name: 'Copy' }))
    await act(async () => {
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(screen.getByRole('button', { name: 'Copied' })).toBeTruthy()
    mounted.unmount()
    expect(vi.getTimerCount()).toBe(0)
  })

  it('consumed steering renders as a plain user bubble and keeps copy without branch', () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    })
    const view = render(
      <MessageItem t={t} node={{
        kind: 'steering', messageId: 'steer-message', seq: 2, time: 1_000, turn: 1, source: null,
        content: [{ type: 'text', text: 'steer!' }, { type: 'image', data: 'x' }] as never,
      } as never}
      />,
    )
    expect(view.queryByText('Steering')).toBeNull()
    expect(view.getByText('steer!')).toBeTruthy()
    expect(view.getByText(/Extra content block/)).toBeTruthy()
    fireEvent.click(view.getByRole('button', { name: 'Copy' }))
    expect(writeText).toHaveBeenCalledWith('steer!')
    expect(view.queryByRole('button', { name: 'Branch into a new conversation' })).toBeNull()
  })

  it('context uses the Tool calls disclosure chrome and keeps its body collapsed by default', () => {
    const ctxView = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'line one\n\nline two' }],
        source: { kind: 'plugin', plugin: 'fixture', empty: {}, list: [] },
        provenance: { role: 'inject', label: 'fixture' },
        form: null,
      } as never}
      />,
    )
    const disclosure = ctxView.getByRole('button', { name: /^Context injection\s*fixture$/ })
    expect(disclosure.getAttribute('aria-expanded')).toBe('false')
    expect(ctxView.container.querySelector('[data-context-injection-body]')).toBeNull()
    expect(ctxView.container.querySelector('svg')).not.toBeNull()
    expect(ctxView.container.querySelector('[data-context-recall-icon]')).toBeNull()

    fireEvent.click(disclosure)
    expect(disclosure.getAttribute('aria-expanded')).toBe('true')
    // An unknown form renders the opaque body: the model-facing text keeps its
    // real line breaks instead of being escaped into one JSON line, and the
    // remaining source data follows it as fields.
    expect(ctxView.container.querySelector('[data-context-text]')?.textContent)
      .toBe('line one\n\nline two')
    const fields = [...ctxView.container.querySelectorAll('[data-context-fields] dt')].map(node => node.textContent)
    expect(fields).toEqual(['plugin', 'empty', 'list'])

    fireEvent.keyDown(disclosure, { key: ' ' })
    expect(disclosure.getAttribute('aria-expanded')).toBe('false')
  })

  it('the instructions form names the files it reconciled above their text', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: '<system-reminder>\nInstructions from: AGENTS.md\n</system-reminder>' }],
        source: {
          kind: 'agent-instructions',
          form: 'instructions',
          baseline: true,
          changes: [
            { action: 'set', scope: '.\u0000AGENTS.md', path: 'AGENTS.md', digest: 'abc' },
            { action: 'remove', scope: 'sub\u0000AGENTS.md', path: 'sub/AGENTS.md' },
            { action: 'replace', scope: '.\u0000AGENTS.md', path: 'AGENTS.md' },
          ],
        },
        provenance: { role: 'inject', label: 'AGENTS.md, sub/AGENTS.md' },
        form: 'instructions',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*AGENTS\.md, sub\/AGENTS\.md$/ }))
    const files = [...view.container.querySelectorAll('[data-context-files] li')].map(node => node.textContent)
    expect(files).toEqual(['AGENTS.mdloaded', 'sub/AGENTS.mdremoved'])
    // The `<system-reminder>` framing is part of what the model read, so the
    // body keeps it verbatim rather than presenting a cleaned-up excerpt.
    expect(view.container.querySelector('[data-context-text]')?.textContent)
      .toContain('<system-reminder>')
  })

  it('a delta distinguishes a newly reconciled file from a rewritten one', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'delta' }],
        source: {
          kind: 'agent-instructions',
          form: 'instructions',
          changes: [
            { action: 'set', scope: 'a', path: 'new/AGENTS.md' },
            { action: 'replace', scope: 'b', path: 'old/AGENTS.md' },
          ],
        },
        provenance: { role: 'inject', label: 'new/AGENTS.md, old/AGENTS.md' },
        form: 'instructions',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*new\/AGENTS\.md, old\/AGENTS\.md$/ }))
    const files = [...view.container.querySelectorAll('[data-context-files] li')].map(node => node.textContent)
    expect(files).toEqual(['new/AGENTS.mdadded', 'old/AGENTS.mdupdated'])
  })

  it('keeps an interleaved unknown block in the order the model received it', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [
          { type: 'text', text: 'before' },
          { type: 'future-block', payload: 1 },
          { type: 'text', text: 'after' },
        ],
        source: null,
        provenance: { role: 'inject', label: null },
        form: null,
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: 'Context injection' }))
    const texts = [...view.container.querySelectorAll('[data-context-text]')].map(node => node.textContent)
    expect(texts).toEqual(['before', 'after'])
    expect(view.getByText(/Unknown content block/)).toBeTruthy()
  })

  it('the catalog form lists its durable entries instead of the model-facing prose', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: '<system-reminder>\n<available_skills>\n- `a`: A\n</available_skills>' }],
        source: {
          kind: 'skill-catalog',
          form: 'catalog',
          entries: [{ name: 'a-skill', description: 'Does A' }, { name: 'b-skill', description: 'Does B' }],
        },
        provenance: { role: 'inject', label: 'skill-catalog' },
        form: 'catalog',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*skill-catalog$/ }))
    const entries = [...view.container.querySelectorAll('[data-context-entries] li')].map(node => node.textContent)
    expect(entries).toEqual(['a-skillDoes A', 'b-skillDoes B'])
    expect(view.container.querySelector('[data-context-text]')).toBeNull()
    expect(view.container.querySelector('[data-context-catalog-update]')).toBeNull()
  })

  it('a replacement catalog says so above its entries', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'catalog prose' }],
        source: {
          kind: 'skill-catalog',
          form: 'catalog',
          update: true,
          entries: [{ name: 'a-skill', description: 'Does A' }],
        },
        provenance: { role: 'inject', label: 'skill-catalog' },
        form: 'catalog',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*skill-catalog$/ }))
    expect(view.container.querySelector('[data-context-catalog-update]')?.textContent).toBe('Replacement catalog')
  })

  it('a partially unreadable catalog falls back whole rather than showing a short list', () => {
    // All-or-nothing: a body that replaces the model-facing text must not show
    // a confident, incomplete account of what the model read.
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'catalog prose' }],
        source: {
          kind: 'skill-catalog',
          form: 'catalog',
          entries: [{ name: 'a-skill', description: 'Does A' }, { name: 'b-skill' }],
        },
        provenance: { role: 'inject', label: 'skill-catalog' },
        form: 'catalog',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*skill-catalog$/ }))
    expect(view.container.querySelector('[data-context-entries]')).toBeNull()
    expect(view.container.querySelector('[data-context-text]')?.textContent).toBe('catalog prose')
    // The marker reports what rendered, not what was declared.
    expect(view.container.querySelector('[data-context-injection-body]')?.getAttribute('data-context-form'))
      .toBeNull()
  })

  it('an unreadable instruction list falls back to the opaque body with its fields', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'instruction prose' }],
        source: { kind: 'agent-instructions', form: 'instructions', changes: [{ action: 'set' }] },
        provenance: { role: 'inject', label: 'agent-instructions' },
        form: 'instructions',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*agent-instructions$/ }))
    expect(view.container.querySelector('[data-context-files]')).toBeNull()
    expect(view.container.querySelector('[data-context-text]')?.textContent).toBe('instruction prose')
    expect(view.container.querySelector('[data-context-fields]')).not.toBeNull()
  })

  it('joins adjacent text blocks the way a provider adapter flattens them', () => {
    // No invented separator: showing a line break the model never saw would
    // misreport the request.
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'first' }, { type: 'text', text: 'second' }],
        source: null,
        provenance: { role: 'inject', label: null },
        form: null,
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: 'Context injection' }))
    expect(view.container.querySelector('[data-context-text]')?.textContent).toBe('firstsecond')
  })

  it('bounds an oversized source field, not only the model-facing text', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'short' }],
        source: { kind: 'plugin', note: 'y'.repeat(21_000) },
        provenance: { role: 'inject', label: 'plugin' },
        form: null,
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*plugin$/ }))
    expect(view.container.querySelector('[data-context-fields] dd')?.textContent)
      .toMatch(/… truncated, \d+ characters total$/)
  })

  it('an empty replacement catalog stays a catalog: it retires every earlier name', () => {
    // `renderCatalogUpdate` legitimately publishes zero entries when the last
    // skill disappears; falling back would hide that the catalog was cleared.
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'catalog prose' }],
        source: { kind: 'skill-catalog', form: 'catalog', update: true, entries: [] },
        provenance: { role: 'inject', label: 'skill-catalog' },
        form: 'catalog',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*skill-catalog$/ }))
    expect(view.container.querySelector('[data-context-catalog-update]')?.textContent).toBe('Replacement catalog')
    expect(view.container.querySelectorAll('[data-context-entries] li')).toHaveLength(0)
    expect(view.container.querySelector('[data-context-injection-body]')?.getAttribute('data-context-form'))
      .toBe('catalog')
  })

  it('a catalog whose entries are unreadable falls back to the opaque body', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'catalog prose' }],
        source: { kind: 'skill-catalog', form: 'catalog', entries: 'not-a-list' },
        provenance: { role: 'inject', label: 'skill-catalog' },
        form: 'catalog',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*skill-catalog$/ }))
    expect(view.container.querySelector('[data-context-entries]')).toBeNull()
    expect(view.container.querySelector('[data-context-text]')?.textContent).toBe('catalog prose')
  })

  it('bounds a large catalog and says how many rows it withheld', () => {
    const entries = Array.from({ length: 205 }, (_, index) => ({ name: `s-${index}`, description: 'd' }))
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context', seq: 3, content: [{ type: 'text', text: 'catalog prose' }],
        source: { kind: 'skill-catalog', form: 'catalog', entries },
        provenance: { role: 'inject', label: 'skill-catalog' },
        form: 'catalog',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*skill-catalog$/ }))
    expect(view.container.querySelectorAll('[data-context-entries] li')).toHaveLength(200)
    expect(view.container.querySelector('[data-context-entries-truncated]')?.textContent).toBe('… 5 more')
  })

  it('a catalog keeps a content block this version does not know', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'prose' }, { type: 'future-block', payload: 1 }],
        source: { kind: 'skill-catalog', form: 'catalog', entries: [{ name: 'a', description: 'b' }] },
        provenance: { role: 'inject', label: 'skill-catalog' },
        form: 'catalog',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*skill-catalog$/ }))
    expect(view.getByText(/Unknown content block/)).toBeTruthy()
  })

  it('an instruction change with an unrecognized action falls back whole', () => {
    // The action decides the word the row shows, so an unknown one cannot be
    // presented as loaded or updated.
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'instruction prose' }],
        source: { kind: 'agent-instructions', form: 'instructions', changes: [{ action: 'merge', path: 'A.md' }] },
        provenance: { role: 'inject', label: 'agent-instructions' },
        form: 'instructions',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*agent-instructions$/ }))
    expect(view.container.querySelector('[data-context-files]')).toBeNull()
    expect(view.container.querySelector('[data-context-text]')?.textContent).toBe('instruction prose')
  })

  it('the opaque fallback keeps a form declaration this version cannot present', () => {
    // Otherwise a newer or foreign log's declared shape vanishes from the UI.
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context', seq: 3, content: [{ type: 'text', text: 'x' }],
        source: { kind: 'plugin', plugin: 'later', form: 'a-later-form' },
        provenance: { role: 'inject', label: 'later' },
        form: null,
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*later$/ }))
    const fields = [...view.container.querySelectorAll('[data-context-fields] dt')].map(node => node.textContent)
    expect(fields).toEqual(['plugin', 'form'])
  })

  it('the snapshot form attributes each part to the subsystem that produced it', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'Current runtime context.\n\nsandbox\n\nworkspace' }],
        source: {
          kind: 'plugin',
          plugin: '@hydraharness/harness-system-prompt',
          form: 'snapshot',
          sections: [{ name: 'sandbox:policy', text: 'workspace-write' }, { name: 'workspace', text: '/repo' }],
        },
        provenance: { role: 'inject', label: '@hydraharness/harness-system-prompt' },
        form: 'snapshot',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*@hydraharness\/harness-system-prompt$/ }))
    const rows = [...view.container.querySelectorAll('[data-context-sections] div')].map(node => node.textContent)
    expect(rows).toEqual(['sandbox:policyworkspace-write', 'workspace/repo'])
  })

  it('a notice puts its account on the collapsed row', () => {
    // The whole point of the form: readable without expanding.
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'background job bash-1 finished.' }],
        source: { kind: 'plugin', plugin: 'tool-jobs', form: 'notice', summary: 'bash pnpm test [status: completed]' },
        provenance: { role: 'inject', label: 'tool-jobs' },
        form: 'notice',
      } as never}
      />,
    )
    expect(view.container.querySelector('[data-context-summary]')?.textContent)
      .toBe('bash pnpm test [status: completed]')
    expect(view.container.querySelector('[data-context-injection-body]')).toBeNull()
  })

  it('a notice without its account falls back to the opaque body', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context', seq: 3, content: [{ type: 'text', text: 'notice prose' }],
        source: { kind: 'plugin', plugin: 'tool-jobs', form: 'notice' },
        provenance: { role: 'inject', label: 'tool-jobs' },
        form: 'notice',
      } as never}
      />,
    )
    expect(view.container.querySelector('[data-context-summary]')).toBeNull()
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*tool-jobs$/ }))
    expect(view.container.querySelector('[data-context-fields]')).not.toBeNull()
  })

  it('each form falls back to the opaque body when its required facts are unreadable', () => {
    // The fallback chain is the load-bearing wall: every dedicated form must
    // reach it, and the row marker must not claim a form that did not render.
    const cases = [
      { form: 'snapshot', source: { kind: 'plugin', form: 'snapshot', sections: 'not-a-list' }, label: 'plugin' },
      { form: 'relay', source: { kind: 'subagent-report', form: 'relay' }, label: 'subagent-report' },
      { form: 'recall', source: { kind: 'session-reference', form: 'recall', references: [{ label: 'x' }] }, label: 'session-reference' },
    ] as const
    for (const { form, source, label } of cases) {
      cleanup()
      const view = render(
        <MessageItem t={t} node={{
          kind: 'context', seq: 3, content: [{ type: 'text', text: `${form} prose` }],
          source, provenance: { role: 'inject', label }, form,
        } as never}
        />,
      )
      fireEvent.click(view.getByRole('button', { name: new RegExp(`^Context injection\\s*${label}$`) }))
      expect(view.container.querySelector('[data-context-text]')?.textContent).toBe(`${form} prose`)
      expect(view.container.querySelector('[data-context-injection-body]')?.getAttribute('data-context-form'))
        .toBeNull()
    }
  })

  it('a snapshot states the supersession its framing line carries', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context', seq: 3, content: [{ type: 'text', text: 'Current runtime context.' }],
        source: { kind: 'plugin', form: 'snapshot', sections: [{ name: 'sandbox', text: 'w' }] },
        provenance: { role: 'inject', label: 'plugin' },
        form: 'snapshot',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*plugin$/ }))
    expect(view.container.querySelector('[data-context-snapshot-supersedes]')?.textContent)
      .toBe('Supersedes earlier snapshots')
  })

  it('a relay names the agent that sent it above what it said', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'child report body' }],
        source: { kind: 'subagent-report', form: 'relay', senderSessionId: 'child-7' },
        provenance: { role: 'inject', label: 'subagent-report' },
        form: 'relay',
      } as never}
      />,
    )
    fireEvent.click(view.getByRole('button', { name: /^Context injection\s*subagent-report$/ }))
    expect(view.container.querySelector('[data-context-relay-sender]')?.textContent).toBe('From session child-7')
    expect(view.container.querySelector('[data-context-text]')?.textContent).toBe('child report body')
  })

  it('a recall reports how much of each source session survived the read', () => {
    // Recalled context is bounded on the way in, so hiding the omitted count
    // would overstate what the model received.
    const view = render(
      <MessageItem t={t} node={{
        kind: 'context',
        seq: 3,
        content: [{ type: 'text', text: 'recalled material' }],
        source: {
          kind: 'session-reference',
          form: 'recall',
          version: 1,
          references: [
            { label: 'Refactor loader', retainedMessages: 18, omittedMessages: 42, truncated: true },
            { label: 'Fix CI', retainedMessages: 3, omittedMessages: 0, truncated: false },
          ],
        },
        provenance: { role: 'recall', label: 'Refactor loader, Fix CI' },
        form: 'recall',
      } as never}
      />,
    )
    expect(view.container.querySelector('[data-context-recall-icon]')).not.toBeNull()
    fireEvent.click(view.getByRole('button', { name: /^Session recall\s*Refactor loader, Fix CI$/ }))
    const rows = [...view.container.querySelectorAll('[data-context-recalls] li')].map(node => node.textContent)
    expect(rows).toEqual(['Refactor loader18 kept · 42 omittedtruncated', 'Fix CI3 kept · 0 omitted'])
    expect(view.container.querySelector('[data-context-text]')?.textContent).toBe('recalled material')
  })

  it('unknown nodes retain the generic JSON row', () => {
    const unknownView = render(
      <MessageItem t={t} node={{ kind: 'unknown', seq: 4, type: 'surface/next', data: { x: 1 } } as never} />,
    )
    expect(unknownView.getByText(/Unknown surface event: surface\/next/)).toBeTruthy()
  })

  it('a compaction marker discloses its summary and never shows the framed checkpoint', () => {
    const view = render(
      <MessageItem t={t} node={{
        kind: 'compaction', seq: 5, time: 1_000,
        summary: '## Summary title\n\nRetained facts.',
        summaryEventSeq: 4,
        shadowedItemCount: 16,
        shadowedTokenCount: 11_309,
      }}
      />,
    )
    const row = view.getByRole('button', { name: /Context compacted/ })
    expect(row.getAttribute('aria-expanded')).toBe('false')
    expect(view.getByText('Compacted 16 history items (~11309 tokens)')).toBeTruthy()
    expect(view.queryByText(/Retained facts/)).toBeNull()
    fireEvent.click(row)
    expect(row.getAttribute('aria-expanded')).toBe('true')
    expect(view.getByRole('heading', { name: 'Summary title' })).toBeTruthy()
    fireEvent.click(row)
    expect(row.getAttribute('aria-expanded')).toBe('false')
  })

  it('a marker whose cited summary event fell outside the window is not expandable', () => {
    const view = render(<MessageItem t={t} node={{
      kind: 'compaction', seq: 6, time: 1_000, summary: null,
      summaryEventSeq: null, shadowedItemCount: null, shadowedTokenCount: null,
    }} />)
    const row = view.getByRole('button', { name: /Context compacted/ })
    expect(row).toHaveProperty('disabled', true)
    expect(row.getAttribute('aria-expanded')).toBeNull()
    expect(view.getByText('Compaction summary unavailable')).toBeTruthy()
    fireEvent.click(row) // a disabled control stays collapsed
    expect(row.getAttribute('aria-expanded')).toBeNull()
  })

  it('collapses retry details behind the durable model retry status', () => {
    vi.useFakeTimers()
    vi.setSystemTime(10_000)
    const view = render(
      <MessageItem
        t={t}
        node={{
          kind: 'model-retry',
          retryId: RETRY_ID,
          seq: 5,
          time: 10_000,
          retryState: 'scheduled',
          turn: 1,
          step: 0,
          provider: 'mock',
          mode: 'normal',
          policyKey: 'mock-normal',
          retry: 1,
          maxRetries: 2,
          delayMs: 2_500.4,
          failure: { code: 'TRANSPORT', message: 'Connection reset' },
        }}
      />,
    )
    const details = view.container.querySelector('details')
    const summary = view.container.querySelector('summary')
    expect(details?.open).toBe(false)
    expect(details?.dataset.active).toBe('true')
    expect(view.getByRole('status').textContent).toBe('Retrying model request (1/2) · 3s')
    expect(view.getByText('Retry delay:').parentElement?.textContent).toBe('Retry delay: 2500ms')
    expect(view.getByText('Failure reason:').parentElement?.textContent).toBe('Failure reason: Connection reset')

    act(() => { vi.advanceTimersByTime(1_100) })
    expect(view.getByRole('status').textContent).toBe('Retrying model request (1/2) · 2s')
    act(() => { vi.advanceTimersByTime(1_000) })
    expect(view.getByRole('status').textContent).toBe('Retrying model request (1/2) · 1s')

    view.rerender(
      <MessageItem
        t={t}
        node={{
          kind: 'model-retry',
          retryId: RETRY_ID,
          seq: 6,
          time: 12_100,
          retryState: 'scheduled',
          turn: 2,
          step: 0,
          provider: 'mock',
          mode: 'normal',
          policyKey: 'mock-normal',
          retry: 2,
          maxRetries: 2,
          delayMs: 3_500.4,
          failure: { code: 'TRANSPORT', message: 'Disconnected again' },
        }}
      />,
    )
    expect(view.getByRole('status').textContent).toBe('Retrying model request (2/2) · 4s')

    if (summary === null) throw new Error('retry summary missing')
    fireEvent.click(summary)
    expect(details?.open).toBe(true)

    view.rerender(
      <MessageItem t={t} node={{
        kind: 'model-retry',
        retryId: RETRY_ID,
        seq: 6,
        time: 12_100,
        retryState: 'started',
        turn: 2,
        step: 0,
        provider: 'mock',
        mode: 'normal',
        policyKey: 'mock-normal',
        retry: 2,
        maxRetries: 2,
        delayMs: 3_500.4,
        failure: { code: 'TRANSPORT', message: 'Disconnected again' },
      }}
      />,
    )
    expect(details?.dataset.active).toBeUndefined()
    expect(view.getByRole('status').textContent).toBe('Retried model request (2/2) · 4s')

    view.rerender(
      <MessageItem t={t} node={{
        kind: 'model-retry',
        retryId: RETRY_ID,
        seq: 7,
        time: 12_100,
        retryState: 'started',
        turn: 3,
        step: 0,
        provider: 'mock',
        mode: 'always',
        policyKey: 'mock-always',
        retry: 3,
        delayMs: 3_500.4,
        failure: { code: 'TRANSPORT', message: 'Keep retrying' },
      }}
      />,
    )
    expect(view.getByRole('status').textContent).toBe('Retried model request (3/∞) · 4s')

    view.rerender(
      <MessageItem t={t} node={{
        kind: 'model-retry',
        retryId: RETRY_ID,
        seq: 8,
        time: 12_100,
        retryState: 'cancelled',
        turn: 4,
        step: 0,
        provider: 'mock',
        mode: 'normal',
        policyKey: 'mock-normal',
        retry: 1,
        maxRetries: 2,
        delayMs: 3_500.4,
        failure: { code: 'TRANSPORT', message: 'Cancelled by user' },
      }}
      />,
    )
    expect(view.getByRole('status').textContent).toBe('Model request retry cancelled (1/2) · 4s')
  })

})

describe('formatMessageClock', () => {
  const now = new Date(2026, 6, 29, 10, 0).getTime()

  it('keeps HH:mm on the same calendar day', () => {
    expect(formatMessageClock(new Date(2026, 6, 29, 14, 24).getTime(), t, now)).toBe('14:24')
  })

  it('prefixes month and day across days in the same year', () => {
    expect(formatMessageClock(new Date(2026, 0, 1, 14, 24).getTime(), t, now)).toBe('1/1 14:24')
  })

  it('prefixes year, month, and day across years', () => {
    expect(formatMessageClock(new Date(2025, 11, 31, 9, 5).getTime(), t, now)).toBe('2025-12-31 09:05')
  })

  it('arms the next local midnight from an in-day instant', () => {
    const noon = new Date(2026, 6, 29, 12, 0).getTime()
    expect(startOfLocalDay(noon)).toBe(new Date(2026, 6, 29).getTime())
    expect(msUntilNextLocalMidnight(noon)).toBe(12 * 3_600_000)
  })
})

describe('useCalendarDay boundary refresh', () => {
  beforeEach(() => {
    vi.useFakeTimers()
  })
  afterEach(() => {
    vi.useRealTimers()
  })

  it('widens a same-day user clock after local midnight', () => {
    const dayStart = new Date(2026, 6, 29, 23, 50).getTime()
    vi.setSystemTime(dayStart)
    const time = new Date(2026, 6, 29, 14, 24).getTime()
    render(
      <MessageItem t={t} node={{
        kind: 'user', seq: 1, time,
        content: [{ type: 'text', text: 'night bubble' }] as never,
        source: null,
      }}
      />,
    )
    expect(screen.getByText('14:24')).toBeTruthy()
    act(() => {
      vi.advanceTimersByTime(msUntilNextLocalMidnight(dayStart) + 1)
    })
    expect(screen.getByText('7/29 14:24')).toBeTruthy()
  })
})

describe('small branch tails', () => {
  it('AssistantMarkdown single-line reasoning summary skips the newline cut', () => {
    const view = render(
      <AssistantMarkdown
        t={t}
        blocks={[{ kind: 'reasoning', text: 'one-liner' }]}
        streaming={false}
        renderMessageImages={renderMessageImages}
      />,
    )
    expect(view.getByText('one-liner')).toBeTruthy()
  })

  it('StatsLine omits the cache-hit segment when no input accounting exists at all', () => {
    // Cache hit is null only when all three prompt buckets are zero (pure
    // output accounting) — any billed input makes it a real 0%.
    const nodes = [{
      kind: 'assistant', seq: 1, time: 1_000, turn: 1, step: 1, blocks: [], usage: { outputTokens: 10 },
    }] as const
    const snap = { chat: chatSnapshotFixture({ nodes }), nodes }
    const source = { getSnapshot: () => snap, subscribe: () => () => {} }
    const view = render(
      <StatsLine
        t={t}
        useSession={bindSnapshotSelector(source) as unknown as StatsLineProps['useSession']}
        useProjection={(key: string) => key === 'tokenUsage'
          ? { uncachedInputTokens: 0, outputTokens: 10, cacheReadTokens: 0, cacheWriteTokens: 0 }
          : undefined}
      />,
    )
    expect(view.container.textContent).toBe('1 turns · 1 steps| Input 0 tok · Output 10 tok')
  })
})
