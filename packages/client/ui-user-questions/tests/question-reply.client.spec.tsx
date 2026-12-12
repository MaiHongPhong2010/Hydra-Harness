// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import { QuestionReplyView, replyPairsOf } from '../src/client/question-reply.tsx'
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
})
