// @vitest-environment jsdom
/** AppearanceRow behavior: three cubes, selection follows the persisted
 * preference, clicks drive setTheme. */
import { afterEach, describe, expect, it, vi } from 'vitest'
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { createSnapshotStore, type SessionListState, type WorkspaceListState } from '@hydraharness/harness-client-runtime/client'
import { bindSnapshotSelector, useEmptyResource } from '@hydraharness/harness-client-test-runtime'
import { AppearanceRow } from '../src/client/AppearanceRow.tsx'
import type { AppearanceRowComponentProps } from '../src/client/AppearanceRow.tsx'
import { createAppearanceRowStore } from '../src/client/settings-store.ts'
import type { ThemePreference } from '../src/client/index.ts'

afterEach(cleanup)

const COPY: Record<string, string> = {
  'appearance.title': 'Appearance',
  'appearance.light': 'Light',
  'appearance.dark': 'Dark',
  'appearance.system': 'System',
}

/** Empty global standard-kit hooks (the row reads neither). */
function emptySessions() {
  const store = createSnapshotStore<SessionListState>(
    { ids: [], byId: {}, current: undefined, phase: 'ready', subagentsByParent: {}, jobsBySession: {}, currentAddress: undefined })
  return bindSnapshotSelector(store)
}
function emptyWorkspaces() {
  const store = createSnapshotStore<WorkspaceListState>({
    items: [], archivedSessionIds: [], state: 'idle', phase: 'ready', error: null,
    baselinesReady: true, recentWorkspaceId: undefined,
  })
  return bindSnapshotSelector(store)
}

function mount(preference: ThemePreference = 'system', change: (id: ThemePreference) => Promise<void> = async () => {}) {
  // Real store instance — the sanctioned zero-machinery path for tests.
  const store = createAppearanceRowStore().create()
  store.actions.sync(preference, 0)
  const setTheme = vi.fn(change)
  const props: AppearanceRowComponentProps = {
    useResource: useEmptyResource,
    useSessions: emptySessions(),
    useWorkspaces: emptyWorkspaces(),
    useStore: bindSnapshotSelector(store),
    actions: store.actions,
    t: (key: string) => COPY[key] ?? key,
    setTheme,
  }
  render(<AppearanceRow {...props} />)
  return { store, setTheme }
}

const pressed = (name: RegExp): string | null =>
  screen.getByRole('button', { name }).getAttribute('aria-pressed')

describe('AppearanceRow', () => {
  it.each([new Error('Save refused'), 'Save refused'])('retains the accepted appearance after a rejected save: %s', async (failure) => {
    const pending = Promise.withResolvers<undefined>()
    const change = vi.fn<(id: ThemePreference) => Promise<void>>().mockReturnValueOnce(pending.promise).mockResolvedValueOnce(undefined)
    const { store } = mount('dark', change)
    fireEvent.click(screen.getByRole('button', { name: /Light/ }))
    expect(screen.getByRole('status').textContent).toBe('appearance.saving')
    expect(screen.getAllByRole<HTMLButtonElement>('button').every(button => button.disabled)).toBe(true)
    await act(async () => { pending.reject(failure) })
    expect((await screen.findByRole('alert')).textContent).toBe('Save refused')
    expect(pressed(/Dark/)).toBe('true')
    fireEvent.click(screen.getByRole('button', { name: /Light/ }))
    await waitFor(() => { expect(screen.getByRole('status').textContent).toBe('appearance.applies') })
    expect(screen.queryByRole('alert')).toBeNull()
    act(() => { store.actions.sync('light', 1) })
    expect(pressed(/Light/)).toBe('true')
    expect(change.mock.calls).toEqual([['light'], ['light']])
  })

  it('renders the title and three cubes with the preference cube selected', () => {
    mount('dark')
    expect(screen.getByText('Appearance')).toBeDefined()
    expect(pressed(/Dark/)).toBe('true')
    expect(pressed(/Light/)).toBe('false')
    expect(pressed(/System/)).toBe('false')
  })

  it('click drives setTheme; selection follows the store mirror, not the click echo', () => {
    const b = mount('dark')
    fireEvent.click(screen.getByRole('button', { name: /Light/ }))
    expect(b.setTheme).toHaveBeenCalledWith('light')
    // No store write yet: selection is unchanged.
    expect(pressed(/Dark/)).toBe('true')
    act(() => { b.store.actions.sync('light', 1) })
    expect(pressed(/Light/)).toBe('true')
    expect(pressed(/Dark/)).toBe('false')
  })
})
