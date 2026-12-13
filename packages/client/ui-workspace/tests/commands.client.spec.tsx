// @vitest-environment jsdom
/** Session command ownership and the sidebar-independent rename entry. */
import { Context } from '@hydraharness/cordis'
import { act, cleanup, fireEvent, render, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { createSnapshotStore, SlotRegistry } from '@hydraharness/harness-client-runtime/client'
import type { ConversationSnapshot, SessionId, SessionListState, WorkspaceListState } from '@hydraharness/harness-client-runtime/client'
import type { CommandContribution, ClientSessionContext } from '@hydraharness/harness-client-ui-input-trigger/client'
import { LocaleRuntime } from '@hydraharness/harness-client-locale/client'
import { makeTranslate } from '@hydraharness/harness-client-test-runtime'
import { registerWorkspaceCommands } from '../src/client/commands.ts'
import { CommandRenameOverlay, type CommandRenameInjected } from '../src/client/CommandRenameOverlay.tsx'
import { SessionRenameDialog } from '../src/client/SessionRenameDialog.tsx'
import { en } from '../src/client/locales.ts'

afterEach(cleanup)
const SID = 'source' as SessionId
const session: ClientSessionContext = { sessionId: SID }
const t = makeTranslate(en)

async function bench() {
  const ctx = new Context()
  await ctx.plugin(SlotRegistry).await()
  const locale = new LocaleRuntime(ctx)
  ctx.provide('locale', locale)
  locale.register('workspace', { en })
  const snapshot = createSnapshotStore({ running: false, removed: false, subagent: null, openState: 'open' } as ConversationSnapshot)
  const list = createSnapshotStore({ current: SID, byId: { [SID]: { id: SID, title: 'Source', displayTitle: 'Source', running: false, blank: false } } } as SessionListState)
  const workspace = createSnapshotStore({ archivedSessionIds: [], items: [] } as unknown as WorkspaceListState)
  const rename = vi.fn(async (_title: string) => ({ ok: true as const, value: { title: 'Renamed', seq: 1 } }))
  const binding = vi.fn(() => ({ session: { getSnapshot: () => snapshot.getSnapshot(), rename } }))
  const subagentAddress = vi.fn((): undefined | object => undefined)
  const open = vi.fn()
  const fork = vi.fn(async () => 'fork' as SessionId)
  const create = vi.fn(async () => 'new' as SessionId)
  const archiveSession = vi.fn(async () => {})
  ctx.provide('sessions', { list, binding, subagentAddress, fork, create, open } as never)
  ctx.provide('workspaces', { list: workspace, archiveSession } as never)
  const commands = new Map<string, CommandContribution>()
  ctx.provide('commandUi', { register: (command: CommandContribution) => {
    commands.set(command.name, command)
    return () => { commands.delete(command.name) }
  } } as never)
  const slots = ctx.get('slots') as SlotRegistry
  slots.register({ name: 'root', children: { 'conversation.input.overlay': { kind: 'many', scope: 'session' } } } as never, () => null)
  const fiber = ctx.plugin({ inject: ['slots', 'sessions', 'workspaces', 'locale'],
    apply: (scope: Context) => { registerWorkspaceCommands(scope) } })
  await fiber.await()
  await vi.waitFor(() => { expect(commands.size).toBe(4) })
  const action = (name: string) => {
    const ui = commands.get(name)!.ui
    if (ui.kind !== 'action') throw new Error('Expected action')
    return ui
  }
  const branch = commands.get('branch')!.ui
  if (branch.kind !== 'popupSelect') throw new Error('Expected branch choices')
  const overlay = slots.entries('conversation.input.overlay').find(entry => entry.component === CommandRenameOverlay)!
  const injected = (overlay.inject as unknown as () => CommandRenameInjected)()
  return { ctx, fiber, commands, slots, action, branch, injected, snapshot, list, workspace,
    binding, subagentAddress, open, fork, create, archiveSession, rename }
}

describe('workspace chat commands', () => {
  it('registers all four commands and releases the overlay and contributions on disposal', async () => {
    const b = await bench()
    expect([...b.commands.keys()]).toEqual(['branch', 'archive', 'new', 'rename'])
    expect(b.action('rename').acceptsArgs).toBe(true)
    expect(b.action('new').acceptsArgs).toBeUndefined()
    await b.fiber.dispose()
    expect(b.commands.size).toBe(0)
    expect(b.slots.entries('conversation.input.overlay')).toHaveLength(0)
  })

  it('offers both branch modes and opens the accepted child in its source window', async () => {
    const b = await bench()
    expect(await b.branch.options(session, new AbortController().signal)).toEqual([
      { id: 'workspace', label: 'Current workspace' }, { id: 'worktree', label: 'New Git worktree' },
    ])
    for (const id of ['workspace', 'worktree']) {
      await b.branch.onSelect({ id, label: id }, session)
      expect(b.fork).toHaveBeenLastCalledWith({ sessionId: SID, increaseTitle: true, worktree: id === 'worktree' })
      expect(b.open).toHaveBeenLastCalledWith('fork')
    }
    await b.fiber.dispose()
  })

  it('rejects cancelled, blank, stale and refused branches without changing selection', async () => {
    const b = await bench()
    const aborted = new AbortController()
    aborted.abort()
    await expect(b.branch.options(session, aborted.signal)).rejects.toThrow('cancelled')
    await expect(b.branch.onSelect({ id: 'other', label: 'Other' }, session)).rejects.toThrow('Choose')
    b.list.set({ ...b.list.getSnapshot(), byId: { [SID]: { ...b.list.getSnapshot().byId[SID]!, blank: true } } })
    expect(b.commands.get('branch')!.available(session)).toBe(true)
    await expect(b.branch.options(session, new AbortController().signal)).rejects.toThrow('no history')
    await expect(b.branch.onSelect({ id: 'workspace', label: 'Workspace' }, session)).rejects.toThrow('no history')
    b.list.set({ ...b.list.getSnapshot(), byId: { [SID]: { ...b.list.getSnapshot().byId[SID]!, blank: false } } })
    b.fork.mockRejectedValueOnce(new Error('Worktree is unavailable outside Git'))
    await expect(b.branch.onSelect({ id: 'worktree', label: 'Worktree' }, session)).rejects.toThrow('outside Git')
    expect(b.open).not.toHaveBeenCalled()
    await b.fiber.dispose()
  })

  it('rechecks session eligibility before every operation', async () => {
    const b = await bench()
    const source = b.snapshot.getSnapshot()
    const initial = b.list.getSnapshot()
    for (const patch of [{ running: true }, { removed: true }, { openState: 'error' }, { subagent: {} }]) {
      b.snapshot.set({ ...source, ...patch } as ConversationSnapshot)
      expect(b.commands.get('rename')!.available(session)).toBe(false)
      await expect(b.action('archive').run(session, '')).rejects.toThrow('unavailable')
    }
    b.snapshot.set(source)
    b.binding.mockReturnValueOnce(undefined as never)
    expect(b.commands.get('new')!.available(session)).toBe(false)
    for (const patch of [{ running: true }, { origin: 'subagent' }, { pendingInteraction: {} }]) {
      b.list.set({ ...initial, byId: { [SID]: { ...initial.byId[SID]!, ...patch } } } as SessionListState)
      expect(b.commands.get('rename')!.available(session)).toBe(false)
    }
    b.list.set(initial)
    b.subagentAddress.mockReturnValueOnce({})
    expect(b.commands.get('rename')!.available(session)).toBe(false)
    b.workspace.set({ ...b.workspace.getSnapshot(), archivedSessionIds: [SID] })
    expect(b.commands.get('rename')!.available(session)).toBe(false)
    b.workspace.set({ ...b.workspace.getSnapshot(), archivedSessionIds: [] })
    expect(b.commands.get('rename')!.available({ sessionId: 'missing' as SessionId })).toBe(false)
    const captured = b.commands.get('rename')!
    await b.fiber.dispose()
    expect(captured.available(session)).toBe(false)
    expect(b.archiveSession).not.toHaveBeenCalled()
  })

  it('creates a fresh chat in the source workspace or a fresh standalone task', async () => {
    const b = await bench()
    await b.action('new').run(session, '')
    expect(b.create).toHaveBeenLastCalledWith({ projectless: true })
    expect(b.open).toHaveBeenLastCalledWith('new')
    b.workspace.set({ ...b.workspace.getSnapshot(), items: [{ workspaceId: 'workspace', sessionIds: [SID] }] as never })
    await b.action('new').run(session, '')
    expect(b.create).toHaveBeenLastCalledWith({ workspaceId: 'workspace' })
    await b.fiber.dispose()
  })

  it('holds one operation per owner and avoids selecting into a changed window', async () => {
    const b = await bench()
    let finish!: (value: SessionId) => void
    b.create.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve }))
    const pending = b.action('new').run(session, '')
    expect(b.commands.get('archive')!.available(session)).toBe(false)
    await expect(b.action('archive').run(session, '')).rejects.toThrow('unavailable')
    b.list.set({ ...b.list.getSnapshot(), current: 'other' as SessionId })
    finish('created' as SessionId)
    await pending
    expect(b.open).not.toHaveBeenCalled()
    expect(b.commands.get('archive')!.available(session)).toBe(true)
    await b.action('archive').run(session, '')
    expect(b.archiveSession).toHaveBeenCalledWith(SID)
    await b.fiber.dispose()
  })

  it('does not select after plugin disposal or hide operation failures', async () => {
    const b = await bench()
    let finish!: (value: SessionId) => void
    b.create.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve }))
    const pending = b.action('new').run(session, '')
    await b.fiber.dispose()
    finish('created' as SessionId)
    await pending
    expect(b.open).not.toHaveBeenCalled()
  })

  it('renames inline or opens the shared editor, preserving the captured owner', async () => {
    const b = await bench()
    await b.action('rename').run(session, '  Pinned name  ')
    expect(b.rename).toHaveBeenCalledWith('Pinned name')
    await b.action('rename').run(session, '')
    expect(b.injected.hooks.renameRequest.getSnapshot()).toEqual({ sessionId: SID, currentTitle: 'Source' })
    b.injected.closeRename('other' as SessionId)
    expect(b.injected.hooks.renameRequest.getSnapshot()).toBeDefined()
    b.injected.closeRename(SID)
    expect(b.injected.hooks.renameRequest.getSnapshot()).toBeUndefined()
    const automatic = { ...b.list.getSnapshot().byId[SID]! }
    delete automatic.title
    b.list.set({ ...b.list.getSnapshot(), byId: { [SID]: automatic } })
    await b.action('rename').run(session, '')
    expect(b.injected.hooks.renameRequest.getSnapshot()?.currentTitle).toBe('')
    b.rename.mockResolvedValueOnce({ ok: false, error: { message: 'Rename denied' } } as never)
    await expect(b.action('rename').run(session, 'New title')).rejects.toThrow('Rename denied')
    await b.fiber.dispose()
  })
})

describe('shared Session rename editor', () => {
  it('keeps errors and IME composition local, then closes on acceptance', async () => {
    const renameSession = vi.fn<(id: SessionId, title: string) => Promise<void>>()
      .mockRejectedValueOnce('Host refused')
      .mockResolvedValueOnce()
    const close = vi.fn()
    const view = render(<SessionRenameDialog target={{ sessionId: SID, currentTitle: 'Source' }} renameSession={renameSession} onClose={close} t={t} />)
    const input = view.getByLabelText('Session name')
    fireEvent.focus(input)
    fireEvent.change(input, { target: { value: '   ' } })
    fireEvent.keyDown(input, { key: 'Enter' })
    expect(renameSession).not.toHaveBeenCalled()
    fireEvent.change(input, { target: { value: ' Changed ' } })
    fireEvent.compositionStart(input)
    fireEvent.keyDown(input, { key: 'Enter' })
    expect(renameSession).not.toHaveBeenCalled()
    fireEvent.compositionEnd(input)
    fireEvent.keyDown(input, { key: 'Escape' })
    fireEvent.keyDown(input, { key: 'Enter' })
    await waitFor(() => { expect(view.getByRole('alert').textContent).toBe('Host refused') })
    fireEvent.click(view.getByRole('button', { name: 'Rename' }))
    await waitFor(() => { expect(close).toHaveBeenCalledOnce() })
    expect(renameSession).toHaveBeenLastCalledWith(SID, 'Changed')
  })

  it('does not close while a rename is pending and renders Error messages for retry', async () => {
    let reject!: (reason: Error) => void
    const renameSession = vi.fn(() => new Promise<void>((_resolve, fail) => { reject = fail }))
    const close = vi.fn()
    const view = render(<SessionRenameDialog target={{ sessionId: SID, currentTitle: 'Source' }} renameSession={renameSession} onClose={close} t={t} />)
    fireEvent.click(view.getByRole('button', { name: 'Rename' }))
    fireEvent.keyDown(view.getByLabelText('Session name'), { key: 'Enter' })
    fireEvent.click(view.getByRole('button', { name: t('close') }))
    expect(close).not.toHaveBeenCalled()
    await act(async () => { reject(new Error('Busy Host')) })
    expect(view.getByRole('alert').textContent).toBe('Busy Host')
    fireEvent.click(view.getByRole('button', { name: t('cancel') }))
    expect(close).toHaveBeenCalledOnce()
  })

  it('shows only its own command request without a sidebar and withdraws on unmount', async () => {
    const b = await bench()
    const useRenameRequest: Parameters<typeof CommandRenameOverlay>[0]['useRenameRequest'] =
      selector => selector(b.injected.hooks.renameRequest.getSnapshot())
    const view = render(<CommandRenameOverlay sessionId={SID} useRenameRequest={useRenameRequest}
      closeRename={b.injected.closeRename} renameSession={b.injected.renameSession} t={t} />)
    expect(view.queryByLabelText('Session name')).toBeNull()
    await b.action('rename').run(session, '')
    view.rerender(<CommandRenameOverlay sessionId={SID} useRenameRequest={useRenameRequest}
      closeRename={b.injected.closeRename} renameSession={b.injected.renameSession} t={t} />)
    expect(view.getByLabelText('Session name')).toHaveProperty('value', 'Source')
    fireEvent.click(view.getByRole('button', { name: t('cancel') }))
    expect(b.injected.hooks.renameRequest.getSnapshot()).toBeUndefined()
    view.unmount()
    await b.fiber.dispose()
  })
})
