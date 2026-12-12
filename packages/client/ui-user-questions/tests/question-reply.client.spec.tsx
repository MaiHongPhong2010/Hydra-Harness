// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import { questionReplyDefinition, QuestionReplyView, replyPairsOf } from '../src/client/question-reply.tsx'
import { en } from '../src/client/locales.ts'

afterEach(cleanup)
describe('recorded question replies', () => {
  it('renders the accepted question and answer fields without technical payload metadata', () => {
    const text = JSON.stringify({ version: 1, callId: 'private-wire-call', questions: [{ id: 'q', question: 'Which option?' }], answers: [{ id: 'q', selected: ['A'], custom: 'Custom detail' }] })
    const pairs = replyPairsOf(text)
    render(<QuestionReplyView {...{ node: { data: { seq: 1, callId: 'private-wire-call', text, ...pairs } }, t: (key: keyof typeof en) => en[key] } as Parameters<typeof QuestionReplyView>[0]} />)
    expect(screen.getByText('Which option?')).toBeTruthy()
    expect(screen.getByText('A')).toBeTruthy()
    expect(screen.getByText('Custom detail')).toBeTruthy()
    expect(screen.queryByText(text)).toBeNull()
    expect(screen.queryByText('private-wire-call')).toBeNull()
  })

  it('ignores invalid wire fields and leaves an unreadable payload available for fallback', () => {
    expect(replyPairsOf('{"questions":[null],"answers":[{"id":"q","selected":[1]}]}')).toEqual({ questions: [], answers: [] })
    expect(replyPairsOf('unknown payload')).toEqual({ questions: [], answers: [] })
  })

  it('retains only displayable records from mixed legacy payloads', () => {
    for (const value of [null, [], 1, true, 'text']) expect(replyPairsOf(JSON.stringify(value))).toEqual({ questions: [], answers: [] })
    expect(replyPairsOf(JSON.stringify({ questions: {}, answers: {} }))).toEqual({ questions: [], answers: [] })
    expect(replyPairsOf(JSON.stringify({ questions: [null, 1, {}, { id: 2, question: 'Bad' }, { id: 'q', question: 2 }, { id: 'ok', question: 'Good' }],
      answers: [null, {}, { id: 2, selected: [] }, { id: 'q', selected: 'bad' }, { id: 'q', selected: [false] }, { id: 'ok', selected: [], custom: 9 }, { id: 'a', selected: ['A'] }] })))
      .toEqual({ questions: [{ id: 'ok', question: 'Good' }], answers: [{ id: 'ok', selected: [] }, { id: 'a', selected: ['A'] }] })
  })

  it('renders fallback text, skipped answers and answers without a recorded selection', () => {
    const props = (text: string, questions: { id: string; question: string }[], answers: { id: string; selected: string[] }[]) => ({
      node: { data: { seq: 1, callId: 'reply', text, questions, answers } }, t: (key: keyof typeof en) => en[key],
    } as Parameters<typeof QuestionReplyView>[0])
    const view = render(<QuestionReplyView {...props('Legacy reply text', [], [])} />)
    expect(screen.getByText('Legacy reply text')).toBeTruthy()
    view.rerender(<QuestionReplyView {...props('', [{ id: 'q', question: 'Unanswered' }, { id: 'a', question: 'No choice' }], [{ id: 'a', selected: [] }])} />)
    expect(screen.getAllByText(en['review.skipped'])).toHaveLength(2)
    view.rerender(<QuestionReplyView {...props('', [{ id: 'a', question: 'Chosen' }], [{ id: 'a', selected: ['Selected A'] }])} />)
    expect(screen.getByText('Selected A')).toBeTruthy()
  })

  it('projects only appended late answers and preserves their durable navigation location', () => {
    const definition = questionReplyDefinition
    const event = { type: 'user/message', seq: 12, surfaceOp: 'append', data: { id: 'reply', source: { kind: 'user-question-reply', callId: 'call' }, content: [
      { type: 'text', text: '{"questions":[],"answers":[]}' }, { type: 'image', data: 'ignored' },
    ] } }
    expect(definition.match(event as never)).toEqual({ id: 'reply', role: 'start' })
    for (const other of [{ ...event, type: 'turn/start' }, { ...event, surfaceOp: 'replace' }, { ...event, data: { ...event.data, source: { kind: 'user' } } }]) {
      expect(definition.match(other as never)).toBeNull()
    }
    const state = definition.start({} as never, { event } as never, {} as never)
    expect(state).toEqual({ seq: 12, callId: 'call', text: '{"questions":[],"answers":[]}', questions: [], answers: [] })
    expect(definition.update({ state } as never, {} as never)).toBe(state)
    expect(definition.buildViewNode?.({ state: undefined } as never)).toBeNull()
    const location = { kind: 'resolved', seq: 12 }
    expect(definition.buildViewNode?.({ state, key: 'node-key', id: 'reply', start: { location } } as never)).toMatchObject({ key: 'node-key', id: 'reply', anchorSeq: 12, location, data: state })
    expect(definition.buildViewNode?.({ state, key: 'node-key', id: 'reply' } as never)).toMatchObject({ location: { kind: 'unresolved' } })
    expect(() => definition.start({} as never, { event: { type: 'turn/start' } } as never, {} as never)).toThrow('requires user/message')
    expect(() => definition.start({} as never, { event: { ...event, data: { ...event.data, source: { kind: 'user' } } } } as never, {} as never)).toThrow('requires user/message')
  })
})
