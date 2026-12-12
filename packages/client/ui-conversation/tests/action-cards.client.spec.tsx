// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { SlotTestRuntime } from '@hydraharness/harness-client-test-runtime'
import { LocaleRuntime } from '@hydraharness/harness-client-locale/client'
import type { AssistantMessageNode, SessionId } from '@hydraharness/harness-client-runtime/client'
import { registerActionCards } from '../src/client/action-cards/install.ts'
import { FoldedText, proposalOf } from '../src/client/action-cards/Card.tsx'
import { ActionCardFallback } from '../src/client/action-cards/Fallback.tsx'
import { actionResult } from '../src/client/action-cards/rpc.ts'
import type { ActionCardId, ActionCardProposal, ActionCardView } from '../src/client/action-cards/types.ts'
import { en } from '../src/client/action-cards/locales.ts'
import { CreatorCard, type CreatorCardProps } from '../src/client/action-cards/CreatorCard.tsx'
import { en as creatorEn } from '../src/client/action-cards/creator-locales.ts'
import type { ActionCardResult } from '../src/client/action-cards/types.ts'
import { chatSnapshotFixture } from './chat-snapshot-fixture.client.ts'

afterEach(cleanup)
const ID = 'session' as SessionId
const cardId = (value: string) => value as ActionCardId
const proposal = (id = 'a', turn = 1): ActionCardProposal => ({
  cardId: cardId(id), turn, action: 'unknown', title: `Card ${id}`, brief: 'An optional action.', details: {},
})
const labels = { dismiss: en.dismiss, dismissed: en.dismissed, unavailable: en.unavailable, transport: en.transport }
function turn(ended = true, answer = true) {
  const assistant: AssistantMessageNode = { kind: 'assistant', seq: 2, time: 2, turn: 1, step: 1,
    blocks: answer ? [{ kind: 'text', text: 'The answer.' }] : [] }
  return chatSnapshotFixture({ nodes: [assistant], turnTimings: new Map([[1, { startTime: 1, ...(ended ? { endTime: 3 } : {}) }]]),
    turnEnds: ended ? new Map([[1, 3]]) : new Map() }).timeline.turns.get(1)!
}
async function bench(projection: ActionCardView | undefined) {
  const runtime = await SlotTestRuntime.create()
  const call = vi.fn(async () => ({ ok: true as const, value: {
    status: 'settled', decision: { cardId: 'a', action: 'unknown', phase: 'dismissed' },
  } }))
  runtime.provide('connection', { rpc: { call } })
  const locale = new LocaleRuntime(runtime.ctx)
  runtime.provide('locale', locale)
  runtime.slots.installLocale(locale)
  await runtime.sessions.add({ id: ID })
  const session = runtime.sessions.binding(ID)!.session
  session.projections.set('actionCards', projection)
  await runtime.declare({ 'conversation.chat.actionCards': { kind: 'single', scope: 'session' } })
  const feature = await runtime.mount({ inject: ['slots', 'locale', 'connection'], apply: registerActionCards })
  const owner = { turn: turn(), seq: 2, openFile: () => {} }
  const slot = runtime.renderSlot('conversation.chat.actionCards', owner)
  return { runtime, feature, call, session, slot, owner }
}

describe('Action Card frame', () => {
  it('registers Creator controls in the existing card slot and routes one confirmed creation through its session', async () => {
    const creator = { ...proposal(), action: 'create_personalized_page', details: { slot: 'sidebar-right', initialContent: 'private supplied content' } }
    const view = { proposals: { a: creator }, decisions: {} }
    const b = await bench(view)
    expect(b.runtime.slots.entries('conversation.chat.actionCards.body').filter(entry => entry.options.key === 'create_personalized_page')).toHaveLength(1)
    expect(b.call).not.toHaveBeenCalled()
    expect(b.slot.view.queryByText('private supplied content')).toBeNull()
    expect(b.slot.view.getByLabelText('Location')).toHaveProperty('value', 'sidebar-right')
    expect(b.slot.view.getByRole('button', { name: 'Create' })).toHaveProperty('disabled', true)
    b.call.mockResolvedValue({ ok: true, value: { status: 'settled', decision: { cardId: 'a', action: creator.action, phase: 'creating' } } })
    fireEvent.change(b.slot.view.getByLabelText('Location'), { target: { value: 'sidebar-left' } })
    fireEvent.click(b.slot.view.getByRole('button', { name: 'Create' }))
    await waitFor(() => { expect(b.slot.view.getByRole('status').textContent).toBe('Creating…') })
    expect(b.call).toHaveBeenCalledExactlyOnceWith('/api', 'actionCards/act', {
      args: { sessionId: ID, cardId: 'a', verb: 'create', payload: { slot: 'sidebar-left' } },
    })
    await act(async () => { b.session.projections.set('actionCards', { ...view, decisions: {
      a: { cardId: 'a', action: creator.action, phase: 'installing' },
    } }) })
    expect(b.slot.view.getByRole('status').textContent).toBe('Installing…')
    expect(b.slot.view.queryByRole('button', { name: 'Create' })).toBeNull()
    await b.feature.dispose()
    expect(b.runtime.slots.spec('conversation.chat.actionCards.body')).toBeUndefined()
    await b.runtime.dispose()
  })

  it('uses the lowest card id in the completed answer turn and only contacts the Host after explicit dismissal', async () => {
    const view = { proposals: { z: proposal('z'), a: proposal(), other: proposal('0', 2) }, decisions: {} }
    expect(proposalOf(view, 1)?.cardId).toBe('a')
    const b = await bench(view)
    expect(b.slot.view.getByRole('region', { name: 'Card a' }).getAttribute('data-action-card')).toBe('a')
    expect(b.slot.view.queryByText('Card z')).toBeNull()
    expect(b.call).not.toHaveBeenCalled()
    fireEvent.click(b.slot.view.getByRole('button', { name: 'Not now' }))
    await waitFor(() => { expect(b.call).toHaveBeenCalledOnce() })
    expect(b.call).toHaveBeenCalledWith('/api', 'actionCards/act', { args: { sessionId: ID, cardId: 'a', verb: 'dismiss' } })
    await act(async () => { b.session.projections.set('actionCards', { ...view, decisions: {
      a: { cardId: 'a', action: 'unknown', phase: 'dismissed' },
    } }) })
    expect(b.slot.view.getByRole('status').textContent).toBe('Dismissed')
    expect(b.slot.view.queryByRole('button', { name: 'Not now' })).toBeNull()
    await b.feature.dispose()
    expect(b.runtime.slots.entries('conversation.chat.actionCards')).toHaveLength(0)
    expect(b.runtime.slots.spec('conversation.chat.actionCards.body')).toBeUndefined()
    await b.runtime.dispose()
  })

  it('hides the frame when unsupported, while the turn is open, or without a closing answer', async () => {
    const b = await bench(undefined)
    expect(b.slot.view.queryByRole('region')).toBeNull()
    await act(async () => { b.session.projections.set('actionCards', { proposals: { a: proposal() }, decisions: {} }) })
    b.slot.update({ ...b.owner, turn: turn(false) })
    expect(b.slot.view.queryByRole('region')).toBeNull()
    b.slot.update({ ...b.owner, turn: turn(true, false) })
    expect(b.slot.view.queryByRole('region')).toBeNull()
    b.slot.update(b.owner)
    expect(b.slot.view.getByRole('region', { name: 'Card a' })).toBeTruthy()
    await b.runtime.dispose()
  })

  it('folds wide graphemes by the pinned width budget and preserves the full text without an action', () => {
    const text = `  ${'中'.repeat(131)}\nunchanged suffix  `
    const view = render(<FoldedText text={text} expandLabel="Show more" collapseLabel="Show less" />)
    expect(view.container.querySelector('p')!.textContent).toBe(`${'中'.repeat(130)}…`)
    fireEvent.click(view.getByRole('button', { name: 'Show more' }))
    expect(view.container.querySelector('p')!.textContent).toBe(text)
    expect(view.getByRole('button', { name: 'Show less' }).getAttribute('aria-expanded')).toBe('true')
  })

  it('retains controls and safe errors after refused or unconfirmed actions without fabricating a decision', async () => {
    const action = vi.fn().mockResolvedValueOnce({ status: 'refused', reason: 'internal details are not displayed' })
      .mockRejectedValueOnce(new Error('sensitive server diagnostic'))
    const view = render(<ActionCardFallback decision={undefined} act={action} labels={labels} />)
    fireEvent.click(view.getByRole('button', { name: 'Not now' }))
    await waitFor(() => { expect(view.getByRole('alert').textContent).toBe(en.unavailable) })
    expect(view.container.textContent).not.toContain('internal details')
    fireEvent.click(view.getByRole('button', { name: 'Not now' }))
    await waitFor(() => { expect(view.getByRole('alert').textContent).toBe(en.transport) })
    expect(view.container.textContent).not.toContain('sensitive')
    expect(view.queryByRole('status')).toBeNull()
  })
})

function creatorProps(overrides: Partial<CreatorCardProps> = {}): CreatorCardProps {
  return {
    sessionId: ID,
    proposal: { ...proposal(), action: 'create_personalized_page', details: { slot: 'sidebar-right' } },
    decision: undefined,
    act: vi.fn(async () => ({ status: 'refused', reason: 'private-host-diagnostic' } as const)),
    fallbackLabels: labels,
    t: (key: keyof typeof creatorEn) => creatorEn[key],
    ...overrides,
  } as CreatorCardProps
}

describe('personalized-page Action Card controls', () => {
  it('creates only after a click, retains placement notes and offers cancellation after the creating acknowledgment', async () => {
    let acknowledge!: (result: ActionCardResult) => void
    const action = vi.fn(() => new Promise<ActionCardResult>((resolve) => { acknowledge = resolve }))
    const initial = creatorProps({ act: action })
    const view = render(<CreatorCard {...initial} />)
    expect(action).not.toHaveBeenCalled()
    expect(view.getByLabelText('Location')).toHaveProperty('value', 'sidebar-right')
    expect(view.getByRole('option', { name: 'Right sidebar (unavailable)' })).toHaveProperty('disabled', true)
    expect(view.getByRole('button', { name: 'Create' })).toHaveProperty('disabled', true)
    fireEvent.click(view.getByRole('button', { name: 'Create' }))
    expect(action).not.toHaveBeenCalled()
    fireEvent.change(view.getByLabelText('Location'), { target: { value: 'page' } })
    fireEvent.change(view.getByLabelText('Placement notes (optional)'), { target: { value: '  Beside my project notes  ' } })
    const create = view.getByRole('button', { name: 'Create' })
    fireEvent.click(create)
    fireEvent.click(create)
    expect(action).toHaveBeenCalledExactlyOnceWith('create', { slot: 'page', customLocation: 'Beside my project notes' })
    expect(view.getByLabelText('Location')).toHaveProperty('disabled', true)
    await act(async () => { acknowledge({ status: 'settled', decision: { cardId: cardId('a'), action: initial.proposal.action, phase: 'creating' } }) })
    expect(view.getByRole('status').textContent).toBe('Creating…')
    expect(view.queryByRole('button', { name: 'Create' })).toBeNull()
    fireEvent.click(view.getByRole('button', { name: 'Cancel creation' }))
    expect(action).toHaveBeenLastCalledWith('cancel')
    await act(async () => { acknowledge({ status: 'settled', decision: { cardId: cardId('a'), action: initial.proposal.action, phase: 'cancelled' } }) })
    expect(view.getByRole('status').textContent).toBe('Creation cancelled.')
    expect(view.getByLabelText('Location')).toHaveProperty('value', 'page')
    expect(view.getByLabelText('Placement notes (optional)')).toHaveProperty('value', '  Beside my project notes  ')
    expect(view.getByRole('button', { name: 'Retry creating' })).toBeTruthy()
  })

  it.each(['failed', 'cancelled', 'interrupted', 'unconfirmed'])('restores %s placement and offers an explicit retry or dismissal', async (phase) => {
    const action = vi.fn(async () => ({ status: 'settled', decision: { cardId: cardId('a'), action: 'create_personalized_page', phase: 'dismissed' } } as const))
    const initial = creatorProps({ act: action, decision: { cardId: cardId('a'), action: 'create_personalized_page', phase,
      data: { slot: 'sidebar-left', customLocation: 'Next to projects', errorCode: 'private-error' } } })
    const view = render(<CreatorCard {...initial} />)
    expect(view.getByLabelText('Location')).toHaveProperty('value', 'sidebar-left')
    expect(view.getByLabelText('Placement notes (optional)')).toHaveProperty('value', 'Next to projects')
    expect(view.getByRole('button', { name: 'Retry creating' })).toBeTruthy()
    expect(view.container.textContent).not.toContain('private-error')
    fireEvent.click(view.getByRole('button', { name: 'Not now' }))
    await waitFor(() => { expect(view.getByRole('status').textContent).toBe('Dismissed') })
    expect(action).toHaveBeenCalledExactlyOnceWith('dismiss')
  })

  it('follows later installation, undo and restore projections without replaying creation', async () => {
    const action = vi.fn<CreatorCardProps['act']>(async () => ({ status: 'settled', decision: { cardId: cardId('a'), action: 'create_personalized_page', phase: 'removed' } }))
    const initial = creatorProps({ act: action, decision: { cardId: cardId('a'), action: 'create_personalized_page', phase: 'installing' } })
    const view = render(<CreatorCard {...initial} />)
    expect(view.getByRole('status').textContent).toBe('Installing…')
    expect(view.queryByRole('button')).toBeNull()
    view.rerender(<CreatorCard {...initial} decision={{ ...initial.decision!, phase: 'installed', data: { application: 'unconfirmed' } }} />)
    expect(view.getByRole('status').textContent).toBe('Saved. Check the selected location.')
    fireEvent.click(view.getByRole('button', { name: 'Undo' }))
    await waitFor(() => { expect(view.getByRole('status').textContent).toBe('Removed') })
    expect(action).toHaveBeenCalledExactlyOnceWith('undo')
    action.mockResolvedValueOnce({ status: 'settled', decision: { cardId: cardId('a'), action: 'create_personalized_page', phase: 'installed' } })
    fireEvent.click(view.getByRole('button', { name: 'Restore' }))
    await waitFor(() => { expect(view.getByRole('status').textContent).toBe('Created') })
    expect(action).toHaveBeenLastCalledWith('restore')
    expect(action.mock.calls.some(call => call[0] === 'create')).toBe(false)
  })

  it('keeps a later durable projection authoritative when an old action reply arrives', async () => {
    let acknowledge!: (result: ActionCardResult) => void
    const action = vi.fn(() => new Promise<ActionCardResult>((resolve) => { acknowledge = resolve }))
    const initial = creatorProps({ act: action })
    const view = render(<CreatorCard {...initial} />)
    fireEvent.change(view.getByLabelText('Location'), { target: { value: 'sidebar-left' } })
    fireEvent.click(view.getByRole('button', { name: 'Create' }))
    view.rerender(<CreatorCard {...initial} decision={{ cardId: cardId('a'), action: initial.proposal.action, phase: 'installed' }} />)
    await act(async () => { acknowledge({ status: 'settled', decision: { cardId: cardId('a'), action: initial.proposal.action, phase: 'creating' } }) })
    expect(view.getByRole('status').textContent).toBe('Created')
    expect(view.getByRole('button', { name: 'Undo' })).toBeTruthy()
    expect(view.queryByRole('button', { name: 'Cancel creation' })).toBeNull()
  })

  it('offers safe recovery after refused or lost replies and uses a fallback for unsupported details', async () => {
    const action = vi.fn().mockResolvedValueOnce({ status: 'refused', reason: 'unsupported-location' })
      .mockResolvedValueOnce({ status: 'refused', reason: 'private-host-detail' }).mockRejectedValueOnce(new Error('private-wire-detail'))
    const initial = creatorProps({ act: action })
    const view = render(<CreatorCard {...initial} />)
    fireEvent.change(view.getByLabelText('Location'), { target: { value: 'sidebar-left' } })
    fireEvent.click(view.getByRole('button', { name: 'Create' }))
    await waitFor(() => { expect(view.getByRole('alert').textContent).toBe(creatorEn.unsupportedLocation) })
    fireEvent.click(view.getByRole('button', { name: 'Create' }))
    await waitFor(() => { expect(view.getByRole('alert').textContent).toBe(creatorEn.unavailable) })
    fireEvent.click(view.getByRole('button', { name: 'Create' }))
    await waitFor(() => { expect(view.getByRole('alert').textContent).toBe(creatorEn.transport) })
    expect(view.container.textContent).not.toContain('private-')
    view.rerender(<CreatorCard {...initial} decision={{ cardId: cardId('a'), action: initial.proposal.action, phase: 'installed' }} />)
    expect(view.getByRole('status').textContent).toBe('Created')
    expect(view.queryByRole('alert')).toBeNull()
    view.rerender(<CreatorCard {...initial} proposal={{ ...initial.proposal, details: { slot: 'unknown' } }} />)
    expect(view.queryByRole('button', { name: 'Create' })).toBeNull()
    expect(view.getByRole('button', { name: 'Not now' })).toBeTruthy()
  })
})

describe('native Action Card response decoding', () => {
  it('fences a settled decision to the addressed card and kind and rejects invalid optional data', () => {
    const decision = { cardId: 'a', action: 'unknown', phase: 'dismissed', data: { application: 'restart-required' } }
    expect(actionResult({ status: 'settled', decision }, cardId('a'), 'unknown')).toEqual({ status: 'settled', decision })
    expect(actionResult({ status: 'settled', decision }, cardId('b'), 'unknown')).toBeUndefined()
    expect(actionResult({ status: 'settled', decision }, cardId('a'), 'other')).toBeUndefined()
    expect(actionResult({ status: 'settled', decision: { ...decision, data: [] } }, cardId('a'), 'unknown')).toBeUndefined()
    expect(actionResult({ status: 'accepted' }, cardId('a'), 'unknown')).toBeUndefined()
  })
})
