// @vitest-environment jsdom
import type { ComponentProps } from 'react'
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import type { ConversationSnapshot, SessionId, SessionListState } from '@hydraharness/harness-client-runtime/client'
import { TeamBoardAction } from '../src/client/TeamBoard.tsx'
import { en } from '../src/client/locales.ts'
import type { TeamProjection, AgentTeamTaskView } from '../src/client/types.ts'
import type {} from '../src/client/index.ts'

type Props = ComponentProps<typeof TeamBoardAction>

afterEach(cleanup)

function task(id: string, overrides: Partial<AgentTeamTaskView> = {}): AgentTeamTaskView {
  return { id, revision: 1, subject: `Task ${id}`, description: `Description ${id}`, status: 'pending',
    blockedBy: [], writeScopes: [], ready: true, writeScopeWarnings: [], ...overrides }
}

const dictionary: Readonly<Record<string, string>> = en
const translate: Props['t'] = (key, params) => (dictionary[key] ?? key)
  .replace(/\{(\w+)\}/g, (value: string, name: string) => {
    const parameter = params?.[name]
    return typeof parameter === 'string' || typeof parameter === 'number' ? String(parameter) : value
  })

function props(team: TeamProjection | undefined,
  options: { id?: string; addressed?: boolean; listed?: boolean; available?: boolean | null } = {}): Props {
  const id = (options.id ?? 'root') as SessionId
  const sessions = { byId: { [id]: { id, origin: options.listed === true ? 'subagent' : 'user' } } } as unknown as SessionListState
  const unused = (): never => { throw new Error('The Team board fixture does not read composer or resource state.') }
  return {
    sessionId: id,
    useCapability: selector => selector({ available: options.available === undefined ? true : options.available, hasUsedModel: false }),
    useProjection: () => team,
    useSession: selector => selector({ subagent: options.addressed === true ? {} : null } as ConversationSnapshot),
    useSessions: selector => selector(sessions),
    useWorkspaces: (() => undefined) as Props['useWorkspaces'],
    useResource: unused,
    useInput: unused,
    inputActions: { setDraft: unused, insertQuote: unused, addImages: unused, removeImage: unused, pruneImages: unused, submit: unused },
    t: translate,
  }
}

function openBoard() {
  fireEvent.click(screen.getByRole('button', { name: en.tasks }))
  return screen.getByRole('dialog', { name: en.tasks })
}

describe('root Team board', () => {
  it.each([false, null])('hides retained Team projection when capability is %s', (available) => {
    render(<TeamBoardAction {...props({ enabled: true, tasks: [task('retained')] }, { available })} />)
    expect(screen.queryByRole('button', { name: en.tasks })).toBeNull()
  })

  it.each([
    ['unavailable', undefined],
    ['disabled', { enabled: false, tasks: [task('one')] }],
    ['empty', { enabled: true, tasks: [] }],
    ['deleted-only', { enabled: true, tasks: [task('gone', { status: 'deleted' })] }],
  ] as [string, TeamProjection | undefined][])('hides the launcher for %s projections', (_kind, team) => {
    render(<TeamBoardAction {...props(team)} />)
    expect(screen.queryByRole('button', { name: en.tasks })).toBeNull()
  })

  it.each(['addressed', 'listed'] as const)('hides child sessions identified as %s', (kind) => {
    render(<TeamBoardAction {...props({ enabled: true, tasks: [task('one')] }, { [kind]: true })} />)
    expect(screen.queryByRole('button', { name: en.tasks })).toBeNull()
  })

  it('orders status groups, preserves source order and exposes advisory details without mutation controls', () => {
    const team: TeamProjection = { enabled: true, tasks: [
      task('complete-old', { status: 'completed' }),
      task('pending', { ownerId: 'unnamed-owner' }),
      task('working', { status: 'in_progress', ownerName: 'reviewer/checker', ownerId: 'owner-id',
        writeScopes: ['src/components/'], writeScopeWarnings: ['Another task may write src/components/.'] }),
      task('blocked', { ready: false, blockedBy: ['working', 'outside-window'] }),
      task('complete-new', { status: 'completed' }),
      task('deleted', { status: 'deleted' }),
    ] }
    render(<TeamBoardAction {...props(team)} />)
    const dialog = openBoard()
    const list = within(dialog).getByRole('list', { name: en.tasks })
    expect(within(list).getAllByRole('listitem').map(row => row.getAttribute('data-team-task')))
      .toEqual(['working', 'pending', 'blocked', 'complete-new', 'complete-old'])
    expect(within(dialog).getByText('2 completed · 1 in progress · 2 pending')).toBeTruthy()
    expect(within(list).getByRole('button', { name: /Task blocked/ }).textContent).toContain(en.blocked)
    expect(within(list).queryByText('Task deleted')).toBeNull()
    const working = within(list).getByRole('button', { name: /Task working/ })
    expect(working.getAttribute('aria-expanded')).toBe('false')
    fireEvent.click(working)
    const details = within(dialog).getByRole('region', { name: 'Details for Task working' })
    expect(within(details).getByText('Description working')).toBeTruthy()
    expect(within(details).getByText('reviewer/checker')).toBeTruthy()
    expect(within(details).queryByText('owner-id')).toBeNull()
    expect(within(details).getByText('src/components/')).toBeTruthy()
    expect(within(details).getByRole('region', { name: en.writeWarnings }).textContent)
      .toContain('Another task may write src/components/.')
    expect(within(dialog).queryByRole('textbox')).toBeNull()
    for (const label of ['Create', 'Edit', 'Delete', 'Assign', 'Claim']) expect(within(dialog).queryByRole('button', { name: label })).toBeNull()
    fireEvent.click(within(list).getByRole('button', { name: /Task blocked/ }))
    expect(within(dialog).queryByRole('region', { name: 'Details for Task working' })).toBeNull()
    const blocked = within(dialog).getByRole('region', { name: 'Details for Task blocked' })
    expect(within(blocked).getByText('Task working')).toBeTruthy()
    expect(within(blocked).getByText('outside-window')).toBeTruthy()
    expect(within(blocked).getByText(en.unowned)).toBeTruthy()
    fireEvent.click(within(list).getByRole('button', { name: /Task pending/ }))
    expect(within(dialog).getByRole('region', { name: 'Details for Task pending' }).textContent).toContain('unnamed-owner')
  })

  it('shows a durable failure beside retained tasks and also when no tasks remain', () => {
    const view = render(<TeamBoardAction {...props({ enabled: true, tasks: [task('kept')], failure: 'bad revision' })} />)
    let dialog = openBoard()
    expect(within(dialog).getByRole('alert').textContent).toContain('bad revision')
    expect(within(dialog).getByText('Task kept')).toBeTruthy()
    view.rerender(<TeamBoardAction {...props({ enabled: true, tasks: [], failure: 'bad revision' })} />)
    dialog = screen.getByRole('dialog', { name: en.tasks })
    expect(within(dialog).getByRole('alert').textContent).toContain('bad revision')
    expect(within(dialog).queryByRole('list', { name: en.tasks })).toBeNull()
  })

  it('renders new projection values while open and retains the board data when disabled', () => {
    const initial: TeamProjection = { enabled: true, tasks: [task('one')] }
    const view = render(<TeamBoardAction {...props(initial)} />)
    openBoard()
    view.rerender(<TeamBoardAction {...props({ enabled: true, tasks: [task('one', { status: 'completed', revision: 2 })] })} />)
    expect(screen.getByText('1 completed')).toBeTruthy()
    expect(screen.getByRole('button', { name: /Task one/ }).textContent).toContain(en['status.completed'])
    const disabled = { ...initial, enabled: false }
    view.rerender(<TeamBoardAction {...props(disabled)} />)
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(screen.queryByRole('button', { name: en.tasks })).toBeNull()
    expect(disabled.tasks).toEqual(initial.tasks)
    view.rerender(<TeamBoardAction {...props(initial)} />)
    expect(screen.queryByRole('dialog')).toBeNull()
    const dialog = openBoard()
    expect(within(dialog).getByRole('button', { name: /Task one/ }).getAttribute('aria-expanded')).toBe('false')
  })

  it('keeps viewing state scoped to the selected root and dismisses through shared Modal behavior', () => {
    const team: TeamProjection = { enabled: true, tasks: [task('one')] }
    const view = render(<TeamBoardAction {...props(team)} />)
    let dialog = openBoard()
    fireEvent.click(within(dialog).getByRole('button', { name: /Task one/ }))
    expect(within(dialog).getByRole('region', { name: 'Details for Task one' })).toBeTruthy()
    view.rerender(<TeamBoardAction {...props(team, { id: 'other-root' })} />)
    expect(screen.queryByRole('dialog')).toBeNull()
    dialog = openBoard()
    expect(within(dialog).getByRole('button', { name: /Task one/ }).getAttribute('aria-expanded')).toBe('false')
    fireEvent.keyDown(document, { key: 'Escape' })
    expect(screen.queryByRole('dialog')).toBeNull()
    dialog = openBoard()
    fireEvent.click(within(dialog).getByRole('button', { name: en.close }))
    expect(screen.queryByRole('dialog')).toBeNull()
  })
})


it('shows an unknown root without css module names and collapses expanded task details', () => {
  const view = render(<TeamBoardAction {...props({ enabled: true, tasks: [task('one')] })}
    useSessions={selector => selector({ byId: {} } as SessionListState)} />)
  const dialog = openBoard()
  const row = within(dialog).getByRole('button', { name: /Task one/ })
  fireEvent.click(row); expect(row.getAttribute('aria-expanded')).toBe('true')
  fireEvent.click(row); expect(row.getAttribute('aria-expanded')).toBe('false')
  expect(within(dialog).queryByRole('region')).toBeNull()
  view.unmount()
})
