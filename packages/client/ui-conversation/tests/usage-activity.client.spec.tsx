// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { bindSnapshotSelector, makeTranslate } from '@hydraharness/harness-client-test-runtime'
import { createSnapshotStore, type SessionId, type SessionListState } from '@hydraharness/harness-client-runtime/client'
import { UsageSection } from '../src/client/settings/UsageSection.tsx'
import { en } from '../src/client/locales.ts'

afterEach(() => {
  cleanup()
  vi.useRealTimers()
})

function dashboard(count: number, refresh = vi.fn(async () => {})) {
  vi.useFakeTimers()
  vi.setSystemTime(new Date(2024, 2, 1, 12))
  const ids = Array.from({ length: count }, (_, i) => String(i) as SessionId)
  const state: SessionListState = {
    ids, byId: {}, current: undefined, phase: 'ready',
    subagentsByParent: {}, jobsBySession: {}, currentAddress: undefined,
  }
  for (const id of ids) {
    const model = 'model-' + id
    const title = 'Session ' + id
    const route = { provider: 'local', model }
    const inputTokens = (Number(id) + 1) * 100
    state.byId[id] = {
      id, title, displayTitle: title, running: false, updatedAt: 1, blank: false, cwd: '/work/app-' + id,
      projectionValues: {
        modelTokenUsage: [{ ...route, uncachedInputTokens: inputTokens * 3, cacheReadTokens: 0, cacheWriteTokens: 0, outputTokens: 21 }],
        dailyTokenUsage: ['2023-12-31', '2024-02-29', '2024-03-01'].map(day => ({ ...route, day, inputTokens, outputTokens: 7 })),
      },
    }
  }
  const list = createSnapshotStore(state)
  const unused = (() => { throw new Error('unused') }) as never
  const view = render(<UsageSection close={vi.fn()} openSection={vi.fn()} refresh={refresh}
    useSessions={bindSnapshotSelector(list)} useWorkspaces={unused} useResource={unused} t={makeTranslate(en)} />)
  const button = (name: string) => screen.getByRole('button', { name })
  const cell = (day: string) => view.container.querySelector<HTMLButtonElement>(`[data-usage-day="${day}"]`)!
  const table = () => within(screen.getByRole('table'))
  return { button, cell, table, list }
}

describe('Usage activity', () => {
  it('filters across a leap day, changes workspaces and restores the complete model breakdown', () => {
    const { button, cell, table } = dashboard(2)
    expect(table().getByText('942')).toBeDefined()
    fireEvent.click(cell('2024-02-29'))
    expect(table().getByText('314')).toBeDefined()
    fireEvent.change(screen.getByLabelText('Workspace'), { target: { value: '/work/app-1' } })
    expect(table().queryByText('model-0')).toBeNull()
    expect(table().getByText('207')).toBeDefined()
    fireEvent.click(button('Monthly'))
    fireEvent.click(button('February 2024 · 207 tokens'))
    expect(table().getByText('207')).toBeDefined()
    fireEvent.click(button('Cumulative'))
    fireEvent.click(button('2024 · Jan – Mar · 414 tokens'))
    expect(table().getByText('414')).toBeDefined()
    fireEvent.click(button('Weekly'))
    fireEvent.click(screen.getByRole('button', { name: /Feb 26, 2024.*414 tokens/ }))
    expect(table().getByText('414')).toBeDefined()
    fireEvent.change(screen.getByLabelText('Activity year'), { target: { value: '2023' } })
    expect(table().getByText('207')).toBeDefined()
    fireEvent.click(button('Reset filters'))
    expect(table().getByText('942')).toBeDefined()
  })

  it('moves a single keyboard stop between days and weeks, handles empty ranges and resets on another click', () => {
    const { cell } = dashboard(1)
    const last = cell('2024-03-01')
    act(() => { last.focus() })
    for (const [key, day] of [
      ['ArrowUp', '2024-02-29'], ['ArrowRight', '2024-03-07'], ['ArrowLeft', '2024-02-29'], ['ArrowDown', '2024-03-01'],
      ['Home', '2024-01-01'], ['End', '2024-12-31'], ['Tab', '2024-12-31'],
    ] as const) {
      fireEvent.keyDown(document.activeElement!, { key })
      expect(document.activeElement).toBe(cell(day))
    }
    const empty = cell('2024-01-02')
    fireEvent.mouseEnter(empty)
    expect(screen.getByText('0 tokens')).toBeDefined()
    fireEvent.mouseLeave(empty)
    fireEvent.click(empty)
    expect(screen.getByText('No tokens recorded for this selection.')).toBeDefined()
    fireEvent.click(empty)
    expect(screen.getByRole('table')).toBeDefined()
  })

  it('switches presets and keeps a selected workspace visible beyond the first five', () => {
    const { button, table } = dashboard(6)
    fireEvent.click(button('Show all 6 workspaces'))
    fireEvent.click(button('Show fewer workspaces'))
    fireEvent.change(screen.getByLabelText('Workspace'), { target: { value: '/work/app-0' } })
    expect(screen.getByRole('button', { name: /Session 0/ }).getAttribute('aria-pressed')).toBe('true')
    for (const [period, count] of [['today', '107'], ['month', '107'], ['year', '214'], ['all', '321']] as const) {
      fireEvent.change(screen.getByLabelText('Period'), { target: { value: period } })
      expect(table().getByText(count)).toBeDefined()
    }
    fireEvent.click(screen.getByRole('button', { name: /Session 0/ }))
    expect(table().getByText('model-5')).toBeDefined()
  })

  it('updates a renamed session in both workspace controls without losing the selected folder', () => {
    const { list, table } = dashboard(2)
    fireEvent.click(screen.getByRole('button', { name: /Session 1/ }))
    const snapshot = list.getSnapshot()
    const id = snapshot.ids[1]!
    const title = 'Sửa giao diện'
    act(() => {
      list.set({ ...snapshot, byId: { ...snapshot.byId, [id]: { ...snapshot.byId[id]!, title, displayTitle: title } } })
    })
    expect(screen.getByRole('button', { name: /Sửa giao diện/ }).getAttribute('aria-pressed')).toBe('true')
    expect(screen.getByRole('option', { name: title, selected: true }).getAttribute('value')).toBe('/work/app-1')
    expect(screen.queryByText('Session 1')).toBeNull()
    expect(table().getByText('621')).toBeDefined()
  })

  it('keeps a selected period live across midnight and retries a failed list refresh', async () => {
    const refresh = vi.fn(async () => {}).mockRejectedValueOnce(new Error('offline'))
    const { button } = dashboard(1, refresh)
    await act(async () => {})
    expect(screen.getByRole('alert')).toBeDefined()
    fireEvent.click(button('Retry'))
    expect(refresh).toHaveBeenCalledTimes(2)
    fireEvent.change(screen.getByLabelText('Period'), { target: { value: 'today' } })
    act(() => { vi.advanceTimersByTime(12 * 60 * 60 * 1000) })
    expect(screen.getByRole('status').textContent).toContain('No tokens recorded')
  })
})
