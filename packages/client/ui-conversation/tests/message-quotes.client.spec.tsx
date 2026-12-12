// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render } from '@testing-library/react'
import { makeTranslate } from '@hydraharness/harness-client-test-runtime'
import { en as commonEn } from '@hydraharness/harness-client-locale/src/locales/en.ts'
import type { SessionId } from '@hydraharness/harness-client-runtime/client'
import type { ChatNodeViewProps } from '../src/client/contract/slots.ts'
import { UserMessageNodeView } from '../src/client/chat/MessageItem.tsx'
import { messageQuoteRanges, quotePresentationRanges, quoteTextOf } from '../src/client/chat/quote-text.ts'
import { en } from '../src/client/locales.ts'

afterEach(cleanup)
const t: ChatNodeViewProps['t'] = makeTranslate(en, commonEn)

function unexpectedHook(): never {
  throw new Error('The quote fixture does not provide live session state.')
}

function userProps(text: string): ChatNodeViewProps<'user'> {
  const node: ChatNodeViewProps<'user'>['node'] = {
    key: 'user:1', kind: 'user', id: '1', target: 'chat', anchorSeq: 1,
    location: { kind: 'session' }, visibility: 'visible',
    data: { kind: 'user', seq: 1, time: 1_000, content: [{ type: 'text', text }], source: null, referenceLabels: ['Other chat'] },
  }
  return {
    node, t, renderMessageImages: () => null, useTurnData: () => undefined,
    loadMedia: vi.fn(async () => ''), openFile: vi.fn(), inspectCall: vi.fn(), forkAt: vi.fn(), fileMentions: () => undefined,
    sessionId: 'quote-fixture' as SessionId,
    useSession: unexpectedHook, useProjection: unexpectedHook, useInput: unexpectedHook,
    useSessions: unexpectedHook, useWorkspaces: unexpectedHook, useResource: unexpectedHook,
    inputActions: {} as ChatNodeViewProps<'user'>['inputActions'],
  }
}

describe('literal user message quotes', () => {
  it('recognizes only explicit nonblank blockquote runs with up to three leading spaces', () => {
    const text = 'inline > comparison\n    > indented code\n>\n> \t\nordinary\n   > first\n >\tsecond\n>\nend'
    const ranges = messageQuoteRanges(text)
    expect(ranges.map(range => text.slice(range.start, range.end))).toEqual(['   > first\n >\tsecond\n>'])
    expect(quoteTextOf(text.slice(ranges[0]?.start, ranges[0]?.end))).toBe('first\nsecond\n')
    expect(messageQuoteRanges('>\n > \t')).toEqual([])
    expect(messageQuoteRanges('')).toEqual([])
  })

  it('keeps original UTF-16 offsets and decodes one marker with normalized line endings', () => {
    const text = '😀\r\n  > a\r\n> > nested\r\n>\tthird\r\nend'
    const ranges = messageQuoteRanges(text)
    expect(ranges).toEqual([{ start: 4, end: text.indexOf('\r\nend') }])
    expect(quoteTextOf(text.slice(4, ranges[0]?.end))).toBe('a\n> nested\nthird')
    expect(quoteTextOf('> one\r> two')).toBe('one\ntwo')
  })

  it('replaces only runs of at least two neighboring newlines with the intentional separator', () => {
    for (const [newlines, display] of [[1, undefined], [2, ' '], [3, '\n'], [4, '\n\n']] as const) {
      const gap = '\n'.repeat(newlines)
      const ranges = quotePresentationRanges(`before${gap}> quoted${gap}after`)
      expect(ranges.filter(range => range.kind === 'separator').map(range => range.text))
        .toEqual(display === undefined ? [] : [display, display])
    }
  })

  it('renders quoted HTML, Markdown, and references literally while retaining outside chips', () => {
    const text = '/outside @notes.txt @Other chat\n\n> <img src=x onerror=alert(1)>\n> [link](https://example.com)\n> - list /inside @Other chat\n> > nested\n\nAfter'
    const props = userProps(text)
    const view = render(<UserMessageNodeView {...props} />)
    const quote = view.container.querySelector('blockquote[data-message-quote]')
    expect(quote?.closest('[data-message-quote-source]')).not.toBeNull()
    expect(quote?.textContent).toBe('<img src=x onerror=alert(1)>\n[link](https://example.com)\n- list /inside @Other chat\n> nested')
    expect(quote?.querySelector('img,a,ul,li,blockquote,[data-ref-chip]')).toBeNull()
    expect([...view.container.querySelectorAll('[data-ref-chip]')].map(chip => chip.textContent))
      .toEqual(['/outside', 'notes.txt', 'Other chat'])
    expect(props.node.data.content).toEqual([{ type: 'text', text }])
  })

  it('keeps empty markers and inline comparisons ordinary and restores canonical Markdown for editing', () => {
    const text = 'inline > comparison\n>\n> \t\n\n> selected\n> two\n\nFollow up'
    const view = render(<UserMessageNodeView {...userProps(text)} editMessage={vi.fn(async () => {})} />)
    expect(view.container.querySelectorAll('[data-message-quote]')).toHaveLength(1)
    expect(view.container.textContent).toContain('inline > comparison\n>\n> \t')
    fireEvent.click(view.getByRole('button', { name: 'Edit' }))
    expect((view.getByRole('textbox') as HTMLTextAreaElement).value).toBe(text)
    expect(view.container.querySelector('[data-message-quote-source]')).toBeNull()
  })

  it('renders multiple quote blocks separated by one shared display replacement', () => {
    const view = render(<UserMessageNodeView {...userProps('> first\n\n> second')} />)
    const quotes = [...view.container.querySelectorAll('[data-message-quote]')]
    expect(quotes.map(quote => quote.textContent)).toEqual(['first', 'second'])
    expect(quotes[0]?.nextSibling?.textContent).toBe(' ')
    expect(quotes[0]?.nextSibling?.nextSibling).toBe(quotes[1])
  })
})
