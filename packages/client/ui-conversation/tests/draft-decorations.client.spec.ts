import { describe, expect, it } from 'vitest'
import { InputMachine } from '../src/client/input/machine.ts'
import { deriveDecorations, scanTextRefs } from '../src/client/skeleton/draft-decorations.ts'

describe('composer reference decorations', () => {
  it('keeps lexicon references ahead of overlapping folder tokens and sorts separate matches', () => {
    const lexicon = new Map<'/' | '@', readonly string[]>([['/', ['help']], ['@', ['src']]])
    expect(scanTextRefs('@src/ /help @docs/ @unknown', lexicon)).toEqual([
      { start: 0, end: 4, trigger: '@' },
      { start: 6, end: 11, trigger: '/' },
      { start: 12, end: 18, trigger: '@', appearance: 'folder' },
    ])
    expect(scanTextRefs('', lexicon)).toEqual([])
    expect(scanTextRefs('/help @src', new Map())).toEqual([])
    expect(scanTextRefs('use @"design notes/', new Map())).toEqual([
      { start: 4, end: 19, trigger: '@', appearance: 'folder' },
    ])
  })

  it('renders references with and without a glyph and preserves their invalid state', () => {
    const machine = new InputMachine()
    for (const [ref, appearance] of [['notes', undefined], ['src/', 'folder']] as const) {
      const start = machine.state.draft.length
      machine.dispatch({ type: 'insert-ref', span: { start, end: start, draftRev: machine.state.draftRev },
        reference: { source: 'files', ref, label: ref, clipboardText: `@${ref}`,
          ...(appearance === undefined ? {} : { appearance }) } })
    }
    machine.dispatch({ type: 'set-invalid', invalidIds: [1] })
    expect(deriveDecorations(machine.state).chips).toMatchObject([
      { occurrenceId: 1, label: 'notes', invalid: true },
      { occurrenceId: 2, label: 'src/', appearance: 'folder', invalid: false },
    ])
    expect(deriveDecorations(machine.state).chips[0]).not.toHaveProperty('appearance')
  })

  it('shows a command hint only while its claimed argument is empty', () => {
    const machine = new InputMachine()
    expect(deriveDecorations(machine.state)).toEqual({ token: null, chips: [], textRefs: [], hint: null })
    machine.dispatch({ type: 'draft-changed', draft: '/find' })
    machine.dispatch({ type: 'begin-command', span: { start: 0, end: 5, draftRev: machine.state.draftRev },
      claim: { token: '/find ', hint: 'Search text', submit: async () => ({ kind: 'success' }) } })
    expect(deriveDecorations(machine.state)).toMatchObject({ token: { start: 0, end: 6 }, hint: 'Search text' })
    machine.dispatch({ type: 'draft-changed', draft: '/find notes' })
    expect(deriveDecorations(machine.state)).toMatchObject({ token: { start: 0, end: 6 }, hint: null })
    machine.dispatch({ type: 'draft-changed', draft: 'notes' })
    expect(deriveDecorations(machine.state)).toMatchObject({ token: null, hint: null })
  })
})
