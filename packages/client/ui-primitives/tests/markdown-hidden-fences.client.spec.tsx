// @vitest-environment jsdom
import { cleanup, render } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import * as parser from '../src/markdown/parse.ts'
import { MarkdownText } from '../src/markdown/MarkdownText.tsx'
import { omitMarkdownFences } from '../src/markdown/omit-fences.ts'

afterEach(() => { cleanup(); vi.restoreAllMocks() })
const hidden = ['action-card']
const text = 'Before\n\n```action-card\n{"privatePayload":true}\n```\n\n```json\n{"ordinaryCode":true}\n```\n\nAfter'

describe('composed feature fence rendering', () => {
  it('retains source when a parser node lacks offsets needed for omission', () => {
    const parse = vi.spyOn(parser, 'parseGfm')
    parse.mockReturnValueOnce({ type: 'root', children: [{ type: 'code', lang: 'action-card', value: 'secret' }] })
    expect(omitMarkdownFences(text, hidden)).toBe(text)
    parse.mockReturnValueOnce({ type: 'root', children: [{ type: 'code', lang: 'action-card', value: 'secret',
      position: { start: { line: 1, column: 1, offset: 0 }, end: { line: 3, column: 4 } } }] })
    expect(omitMarkdownFences(text, hidden)).toBe(text)
  })
  it.each([false, true])('hides only exact opted-in fences, including nested and incomplete blocks (streaming=%s)', (streaming) => {
    const view = render(<MarkdownText text={text} streaming={streaming} hiddenFenceLanguages={hidden} />)
    expect(view.container.textContent).not.toContain('privatePayload')
    expect(view.container.textContent).toContain('ordinaryCode')
    expect(view.container.textContent).toContain('Before')
    view.rerender(<MarkdownText text={'> ```action-card\n> nestedPayload\n> ```\n\n~~~action-card\npartialPayload'}
      streaming={streaming} hiddenFenceLanguages={hidden} />)
    expect(view.container.textContent).not.toContain('Payload')
  })

  it('restores literal fences without the capability and resets frozen streaming elements when it changes', () => {
    const source = `${text}\n\nAnother\n\nFinal`
    const view = render(<MarkdownText text={source} streaming />)
    expect(view.container.textContent).toContain('privatePayload')
    view.rerender(<MarkdownText text={source} streaming hiddenFenceLanguages={hidden} />)
    expect(view.container.textContent).not.toContain('privatePayload')
    view.rerender(<MarkdownText text={source} streaming />)
    expect(view.container.textContent).toContain('privatePayload')
  })

  it('omits the same parser-owned fences from plain disclosures without rewriting other source', () => {
    expect(omitMarkdownFences('A *literal*\n\n```action-card\nsecret\n```\n\nB `inline`', hidden))
      .toBe('A *literal*\n\n\n\nB `inline`')
    expect(omitMarkdownFences('```Action-card\ncase remains\n```', hidden)).toContain('case remains')
    expect(omitMarkdownFences('```action-card\nunclosed payload', hidden)).toBe('')
  })
})
