// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import type { ComponentProps } from 'react'
import type { SessionId, WorkspaceId, WorkspaceView } from '@hydraharness/harness-client-runtime/client'
import { ImportRow, type ImportInjected } from '../src/client/ImportRow.tsx'
import { en } from '../src/client/locales.ts'

afterEach(cleanup)

const current = 'current' as SessionId
const workspace: WorkspaceView = {
  workspaceId: 'project' as WorkspaceId, title: 'Research', path: '/project', sessionIds: [current], createdAt: '', updatedAt: '',
}
const accepted = { maxUploadBytes: 1024, maxSessions: 3, account: false }
const completed = {
  workspaceId: 'project', workspacePath: '/project', sessionIds: ['imported'], conversationCount: 2,
  omittedByLimit: 0, skipped: [{ conversationId: 'broken', title: 'Broken', reason: 'invalid' }],
}

function mount(upload: ImportInjected['upload'] = vi.fn(async () => completed), accountEnabled = false, overrides: Partial<ComponentProps<typeof ImportRow>> = {}) {
  const refreshSessions = vi.fn(async () => {})
  const limits = vi.fn(async () => ({ ...accepted, account: accountEnabled }))
  const account = vi.fn(async () => completed)
  const addWorkspace = vi.fn(async () => null)
  const props: ComponentProps<typeof ImportRow> = {
    limits, upload, account, refreshSessions, addWorkspace,
    useWorkspaces: select => select({
      items: [workspace], recentWorkspaceId: workspace.workspaceId, state: 'idle', phase: 'ready',
      error: null, baselinesReady: true, archivedSessionIds: [],
    }),
    useSessions: select => select({
      current, ids: [], byId: {}, phase: 'ready', subagentsByParent: {}, jobsBySession: {}, currentAddress: undefined,
    }),
    useResource: () => ({ status: 'none', value: undefined, failure: undefined }),
    t: key => key in en ? en[key as keyof typeof en] : key,
    ...overrides,
  }
  const view = render(<ImportRow {...props} />)
  return { ...view, props, limits, upload, account, refreshSessions, addWorkspace }
}

async function open() {
  fireEvent.click(screen.getByRole('button', { name: 'Import' }))
  return screen.findByRole('dialog', { name: 'Import DeepSeek chats' })
}

function choose() {
  fireEvent.change(screen.getByLabelText('DeepSeek export ZIP'), {
    target: { files: [new File(['zip'], 'deepseek.zip', { type: 'application/zip' })] },
  })
}

describe('DeepSeek import settings dialog', () => {
  it.each([new Error('Host unavailable'), 'unknown'])('reports limits failures without opening a dialog', async (reason) => {
    mount(undefined, false, { limits: vi.fn(async () => { throw reason }) })
    fireEvent.click(screen.getByRole('button', { name: 'Import' }))
    expect((await screen.findByRole('alert')).textContent).toBe(reason instanceof Error ? reason.message : en.failed)
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('owns one limits request and ignores completion after unloading', async () => {
    let finish!: (value: typeof accepted) => void
    let signal!: AbortSignal
    const limits = vi.fn((value: AbortSignal) => { signal = value; return new Promise<typeof accepted>((resolve) => { finish = resolve }) })
    const bench = mount(undefined, false, { limits })
    const button = screen.getByRole('button', { name: 'Import' })
    act(() => { fireEvent.click(button); fireEvent.click(button) })
    expect(limits).toHaveBeenCalledOnce()
    expect(button.textContent).toBe(en.opening)
    bench.unmount()
    expect(signal.aborted).toBe(true)
    await act(async () => { finish(accepted) })
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it.each([undefined, 'absent' as SessionId])('falls back to recent workspace for current selection %s', async (selected) => {
    const second = { ...workspace, workspaceId: 'second' as WorkspaceId, title: 'Second', sessionIds: [] }
    mount(undefined, false, {
      useSessions: select => select({ current: selected } as never),
      useWorkspaces: select => select({ items: [workspace, second], recentWorkspaceId: second.workspaceId, state: 'idle' } as never),
    })
    await open()
    expect(screen.getByLabelText<HTMLSelectElement>('Import into').value).toBe('second')
    fireEvent.change(screen.getByLabelText('Import into'), { target: { value: 'project' } })
    expect(screen.getByLabelText<HTMLSelectElement>('Import into').value).toBe('project')
  })

  it.each(['loading', 'idle'])('shows workspace selection with no available project while %s', async (state) => {
    mount(undefined, false, {
      useSessions: select => select({ current: undefined } as never),
      useWorkspaces: select => select({ items: [], recentWorkspaceId: undefined, state } as never),
    })
    await open()
    expect(screen.getByLabelText<HTMLSelectElement>('Import into').value).toBe('')
    expect(within(screen.getByRole('dialog')).getByRole('button', { name: 'Import' }).getAttribute('disabled')).toBe('')
  })

  it('falls back to the first non-task workspace and supports adding a workspace', async () => {
    const added = { ...workspace, workspaceId: 'added' as WorkspaceId, title: 'Added' }
    mount(undefined, false, {
      useSessions: select => select({ current: 'absent' } as never),
      useWorkspaces: select => select({ items: [{ ...workspace, workspaceId: 'task', kind: 'task' }, workspace, added], recentWorkspaceId: 'missing' } as never),
      addWorkspace: vi.fn(async () => added),
    })
    const dialog = await open()
    expect(screen.getByLabelText<HTMLSelectElement>('Import into').value).toBe('project')
    fireEvent.click(within(dialog).getByRole('button', { name: en.addWorkspace }))
    await waitFor(() => { expect(screen.getByLabelText<HTMLSelectElement>('Import into').value).toBe('added') })
  })

  it.each([null, new Error('Directory denied'), 'unknown'])('settles a workspace chooser result %s', async (value) => {
    mount(undefined, false, { addWorkspace: vi.fn(async () => { if (value === null) return null; throw value }) })
    const dialog = await open()
    fireEvent.click(within(dialog).getByRole('button', { name: en.addWorkspace }))
    await waitFor(() => { expect(within(dialog).getByRole('button', { name: en.addWorkspace })).toHaveProperty('disabled', false) })
    if (value === null) expect(screen.queryByRole('alert')).toBeNull()
    else expect(screen.getByRole('alert').textContent).toBe(value instanceof Error ? value.message : en.failed)
  })

  it('accepts drag-and-drop and file chooser actions and clears an empty selection', async () => {
    mount()
    const dialog = await open()
    const fileInput = screen.getByLabelText('DeepSeek export ZIP')
    fireEvent.change(fileInput, { target: { files: [] } })
    const drop = fileInput.parentElement!
    fireEvent.dragOver(drop)
    expect(within(drop).getByText(en.drop)).toBeTruthy()
    fireEvent.dragLeave(drop)
    fireEvent.drop(drop, { dataTransfer: { files: [new File(['zip'], 'drop.zip')] } })
    expect(within(dialog).getByText('drop.zip')).toBeTruthy()
    const clicked = vi.spyOn(fileInput, 'click')
    fireEvent.click(within(dialog).getByRole('button', { name: en.change }))
    expect(clicked).toHaveBeenCalledOnce()
    fireEvent.click(within(dialog).getAllByRole('button', { name: 'Close' })[0]!)
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('renders all measured and indeterminate import phases and complete outcomes', async () => {
    let progress!: Parameters<ImportInjected['upload']>[3]
    let finish!: (value: typeof completed & { reusedExportAt: number }) => void
    const upload = vi.fn((_file: File, _workspace: string, _signal: AbortSignal, update: typeof progress) => {
      progress = update
      return new Promise<typeof completed & { reusedExportAt: number }>((resolve) => { finish = resolve })
    })
    const bench = mount(upload)
    const dialog = await open()
    choose()
    const button = within(dialog).getByRole('button', { name: 'Import' })
    act(() => { fireEvent.click(button); fireEvent.click(button) })
    expect(upload).toHaveBeenCalledOnce()
    expect(screen.getByRole('progressbar').hasAttribute('value')).toBe(false)
    for (const update of [
      { type: 'upload', sent: 3, total: 6 }, { type: 'export', state: 'requesting' }, { type: 'export', state: 'waiting' },
      { type: 'download', received: 2, total: null }, { type: 'download', received: 0, total: 0 },
      { type: 'download', received: 2, total: 6 }, { type: 'progress', done: 0, total: 0 }, { type: 'progress', done: 1, total: 3 },
    ] as const) {
      act(() => { progress(update) })
      expect(screen.getByRole('progressbar').getAttribute('aria-label')).toBeTruthy()
    }
    await act(async () => { finish({ ...completed, skipped: [], omittedByLimit: 2, reusedExportAt: 1_700_000_000_000 }) })
    expect(within(dialog).getByRole('status').textContent).toContain('2')
    expect(bench.refreshSessions).toHaveBeenCalledOnce()
  })

  it.each([new Error('Import refused'), 'unknown'])('reports a failed import and refreshes the list', async (reason) => {
    const bench = mount(vi.fn(async () => { throw reason }))
    const dialog = await open()
    choose()
    fireEvent.click(within(dialog).getByRole('button', { name: 'Import' }))
    await waitFor(() => { expect(bench.refreshSessions).toHaveBeenCalledOnce() })
    expect(screen.getByRole('alert').textContent).toBe(reason instanceof Error ? reason.message : en.failed)
  })

  it('reports refresh failure after a successful import', async () => {
    mount(undefined, false, { refreshSessions: vi.fn(async () => { throw new Error('Refresh failed') }) })
    const dialog = await open()
    choose()
    fireEvent.click(within(dialog).getByRole('button', { name: 'Import' }))
    await waitFor(() => { expect(screen.getByRole('alert').textContent).toBe('Refresh failed') })
  })

  it('ignores delayed progress and success after cancellation and suppresses refresh failures', async () => {
    let update!: Parameters<ImportInjected['upload']>[3]
    let finish!: (result: typeof completed) => void
    const upload = vi.fn((_file: File, _workspace: string, _signal: AbortSignal, progress: typeof update) => {
      update = progress
      return new Promise<typeof completed>((resolve) => { finish = resolve })
    })
    mount(upload, false, { refreshSessions: vi.fn(async () => { throw new Error('Late refresh failure') }) })
    const dialog = await open()
    choose()
    fireEvent.click(within(dialog).getByRole('button', { name: 'Import' }))
    const drop = screen.getByLabelText('DeepSeek export ZIP').parentElement!
    fireEvent.dragOver(drop)
    fireEvent.drop(drop, { dataTransfer: { files: [new File(['other'], 'ignored.zip')] } })
    expect(screen.queryByText('ignored.zip')).toBeNull()
    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    await act(async () => { update({ type: 'progress', done: 1, total: 1 }); finish(completed) })
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('revalidates an archive whose reported size changes before submission', async () => {
    const bench = mount()
    const dialog = await open()
    const file = new File(['zip'], 'deepseek.zip')
    fireEvent.change(screen.getByLabelText('DeepSeek export ZIP'), { target: { files: [file] } })
    vi.spyOn(file, 'size', 'get').mockReturnValue(accepted.maxUploadBytes + 1)
    fireEvent.click(within(dialog).getByRole('button', { name: 'Import' }))
    expect(screen.getByRole('alert').textContent).toContain('upload limit')
    expect(bench.upload).not.toHaveBeenCalled()
  })

  it('keeps a canceled limits failure out of an unloaded settings row', async () => {
    let reject!: (error: Error) => void
    const limits = vi.fn(() => new Promise<typeof accepted>((_resolve, fail) => { reject = fail }))
    const bench = mount(undefined, false, { limits })
    fireEvent.click(screen.getByRole('button', { name: 'Import' }))
    bench.unmount()
    await act(async () => { reject(new Error('Closed request')) })
    expect(screen.queryByRole('alert')).toBeNull()
  })
  it('reads limits only on open and defaults to the current workspace', async () => {
    const bench = mount()
    expect(bench.limits).not.toHaveBeenCalled()
    const dialog = await open()
    expect(bench.limits).toHaveBeenCalledOnce()
    expect(within(dialog).getByLabelText<HTMLSelectElement>('Import into').value).toBe('project')
    expect(within(dialog).getByText(/up to 3 recent conversations/)).toBeTruthy()
    expect(within(dialog).getByRole('button', { name: 'Import' })).toHaveProperty('disabled', true)
  })

  it('keeps an accepted file after a rejected replacement and reports partial imports', async () => {
    const bench = mount()
    const dialog = await open()
    choose()
    fireEvent.change(screen.getByLabelText('DeepSeek export ZIP'), { target: { files: [new File(['text'], 'plain.txt')] } })
    expect(within(dialog).getByText('deepseek.zip')).toBeTruthy()
    expect(within(dialog).getByRole('alert').textContent).toContain('ZIP')
    fireEvent.click(within(dialog).getByRole('button', { name: 'Import' }))
    await waitFor(() => { expect(bench.upload).toHaveBeenCalledOnce() })
    await waitFor(() => { expect(bench.refreshSessions).toHaveBeenCalledOnce() })
    expect(within(dialog).getByRole('status').textContent).toContain('1 could not be imported')
  })

  it('aborts and refreshes after closing an import and preserves its notice', async () => {
    let supplied: AbortSignal | undefined
    const upload = vi.fn((_file: File, _workspace: string, signal: AbortSignal) => new Promise<typeof completed>((_resolve, reject) => {
      supplied = signal
      signal.addEventListener('abort', () => { reject(new DOMException('Import cancelled.', 'AbortError')) }, { once: true })
    }))
    const bench = mount(upload)
    const dialog = await open()
    choose()
    fireEvent.click(within(dialog).getByRole('button', { name: 'Import' }))
    await waitFor(() => { expect(supplied).toBeDefined() })
    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    await waitFor(() => { expect(bench.refreshSessions).toHaveBeenCalledOnce() })
    expect(supplied?.aborted).toBe(true)
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(screen.getByRole('status').textContent).toContain('already imported remain available')
  })

  it('aborts its request when the settings row unloads', async () => {
    let supplied: AbortSignal | undefined
    const upload = vi.fn((_file: File, _workspace: string, signal: AbortSignal) => new Promise<typeof completed>((_resolve, reject) => {
      supplied = signal
      signal.addEventListener('abort', () => { reject(new DOMException('Import cancelled.', 'AbortError')) }, { once: true })
    }))
    const bench = mount(upload)
    const dialog = await open()
    choose()
    fireEvent.click(within(dialog).getByRole('button', { name: 'Import' }))
    await waitFor(() => { expect(supplied).toBeDefined() })
    bench.unmount()
    await waitFor(() => { expect(bench.refreshSessions).toHaveBeenCalledOnce() })
    expect(supplied?.aborted).toBe(true)
  })

  it('offers account import when the Host supports it and switches back to ZIP', async () => {
    const bench = mount(undefined, true)
    const dialog = await open()
    expect(within(dialog).getByLabelText<HTMLSelectElement>('Source').value).toBe('account')
    expect(within(dialog).getByText(/Settings → Accounts/)).toBeTruthy()
    fireEvent.click(within(dialog).getByRole('button', { name: 'Import' }))
    await waitFor(() => { expect(bench.account).toHaveBeenCalledOnce() })
    await waitFor(() => { expect(bench.refreshSessions).toHaveBeenCalledOnce() })
    fireEvent.change(within(dialog).getByLabelText('Source'), { target: { value: 'archive' } })
    expect(within(dialog).getByLabelText('DeepSeek export ZIP')).toBeTruthy()
    expect(bench.upload).not.toHaveBeenCalled()
  })
})
