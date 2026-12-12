// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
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

function mount(upload: ImportInjected['upload'] = vi.fn(async () => completed), accountEnabled = false) {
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
  }
  const view = render(<ImportRow {...props} />)
  return { ...view, limits, upload, account, refreshSessions, addWorkspace }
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
