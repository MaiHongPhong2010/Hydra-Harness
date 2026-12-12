import { describe, expect, it, vi } from 'vitest'
import type { ClientContext } from '@hydraharness/harness-client-runtime/client'
import type { DraftAttachmentId } from '../src/client/input/contract.ts'
import { SessionInputShell } from '../src/client/input/facade.ts'
import { formatQuoteText, insertQuoteDraft } from '../src/client/input/quotes.ts'

const id = (value: string): DraftAttachmentId => value as DraftAttachmentId
function shell(acceptsQuote = () => true) {
  const sink = vi.fn(async () => ({ kind: 'success' as const }))
  return { sink, input: new SessionInputShell({ actx: {} as ClientContext, acceptsQuote, defaultSink: sink,
    commandImages: { serialize: async () => [], release: () => {}, unsupportedNotice: () => 'unsupported' } }) }
}

describe('plain Markdown quote insertion', () => {
  it('uses the pinned literal formatter for CRLF, empty lines, spaces, Unicode, and Markdown syntax', () => {
    expect(formatQuoteText('一 *literal*\r\n\r <tag> [link](x) ')).toBe('> 一 *literal*\n> \n>  <tag> [link](x) ')
  })

  it.each([
    { draft: '', at: 0, result: '> line\n\n', caret: 8 },
    { draft: 'draft', at: 5, result: 'draft\n\n> line\n\n', caret: 15 },
    { draft: 'draft\n', at: 6, result: 'draft\n\n> line\n\n', caret: 15 },
    { draft: 'draft\n\n', at: 7, result: 'draft\n\n> line\n\n', caret: 15 },
    { draft: 'beforeAFTER', at: 6, result: 'before\n\n> line\n\nAFTER', caret: 16 },
    { draft: 'before\n\nAFTER', at: 6, result: 'before\n\n> line\n\nAFTER', caret: 16 },
  ])('preserves the surrounding draft at $at in $draft', ({ draft, at, result, caret }) => {
    expect(insertQuoteDraft(draft, 'line', at)).toEqual({ draft: result, caret })
  })

  it('rejects whitespace-only selections and stale caret coordinates without mutation', () => {
    expect(insertQuoteDraft('draft', ' \n ', 2)).toBeUndefined()
    expect(insertQuoteDraft('draft', 'text', 20)).toBeUndefined()
  })

  it('inserts one undoable text edit and retains all unsent attachment groups without submitting', () => {
    const { input, sink } = shell()
    input.setDraft('beforeAFTER')
    input.addImages([id('image')]); input.addFiles([id('file')]); input.addBrowserAnnotations([id('annotation')])
    expect(input.actions.insertQuote('quoted\nsecond', 6)).toBeGreaterThan(6)
    expect(input.snapshot.draft).toBe('before\n\n> quoted\n> second\n\nAFTER')
    expect(input.snapshot.imageIds).toEqual([id('image')])
    expect(input.snapshot.fileIds).toEqual([id('file')])
    expect(input.snapshot.browserAnnotationIds).toEqual([id('annotation')])
    expect(sink).not.toHaveBeenCalled()
    input.undo()
    expect(input.snapshot.draft).toBe('beforeAFTER')
    expect(input.snapshot.fileIds).toEqual([id('file')])
    input.dispose()
  })

  it('refuses blocked, busy, and disposed drafts', () => {
    let writable = false
    const { input } = shell(() => writable)
    input.setDraft('draft')
    const before = input.snapshot
    expect(input.insertQuote('quoted')).toBe(false)
    expect(input.snapshot).toBe(before)
    writable = true
    input.submit()
    expect(input.insertQuote('quoted')).toBe(false)
    input.dispose()
    expect(input.insertQuote('quoted')).toBe(false)
  })
})
