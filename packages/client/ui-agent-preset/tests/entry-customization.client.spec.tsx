// @vitest-environment jsdom

import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import { bindSnapshotSelector } from '@hydraharness/harness-client-test-runtime'
import type { ComponentProps } from 'react'
import { ConversationEntryMenu, RightToolsEntryMenu, SidebarEntryMenu } from '../src/client/EntryCustomizationMenu.tsx'
import { en } from '../src/client/locales.ts'

afterEach(cleanup)

function actions(initialPlugins: boolean) {
  const availability = createSnapshotStore({ plugins: initialPlugins })
  const openPlugins = vi.fn(() => Promise.resolve(true))
  const prepareDraft = vi.fn(() => Promise.resolve())
  return {
    availability, openPlugins, prepareDraft,
    useEntryNavigation: bindSnapshotSelector(availability),
    t: (key: keyof typeof en) => en[key],
  }
}

it('offers browsing only with an available list and keeps the rail trigger accessible', async () => {
  const props = actions(false)
  render(<SidebarEntryMenu {...props as unknown as ComponentProps<typeof SidebarEntryMenu>} wide={false} />)
  const trigger = screen.getByRole('button', { name: en.entrySidebar })
  fireEvent.click(trigger)
  expect(screen.queryByRole('menuitem', { name: en.entryBrowse })).toBeNull()
  expect(screen.getByRole('menuitem', { name: en.entryCreate })).toBeTruthy()
  act(() => { props.availability.set({ plugins: true }) })
  fireEvent.click(screen.getByRole('menuitem', { name: en.entryBrowse }))
  expect(props.openPlugins).toHaveBeenCalledOnce()
  expect(props.prepareDraft).not.toHaveBeenCalled()
  expect(screen.queryByRole('menu')).toBeNull()
  await act(async () => { await Promise.resolve() })
})

it('lists folded views before the conversation actions and uses the region-specific draft', async () => {
  const props = actions(true)
  const selectView = vi.fn()
  render(<ConversationEntryMenu {...props as unknown as ComponentProps<typeof ConversationEntryMenu>}
    foldedViews={[{ id: 'task', label: 'Trajectory' }]} activeViewId="task" selectView={selectView} />)
  const trigger = screen.getByRole('button', { name: en.entryConversation })
  fireEvent.click(trigger)
  const entries = screen.getAllByRole('menuitem')
  expect(entries.map(item => item.textContent)).toEqual(['Trajectory', en.entryBrowse, en.entryCreate])
  fireEvent.click(screen.getByRole('menuitem', { name: 'Trajectory' }))
  expect(selectView).toHaveBeenCalledWith('task')
  expect(props.prepareDraft).not.toHaveBeenCalled()
  fireEvent.click(trigger)
  fireEvent.click(screen.getByRole('menuitem', { name: en.entryCreate }))
  expect(props.prepareDraft).toHaveBeenCalledWith(en.entryConversationPrompt)
  await act(async () => { await Promise.resolve() })
})

it('reports a failed Creator action from the right tools menu', async () => {
  const props = actions(false)
  props.prepareDraft.mockRejectedValueOnce(new Error('blocked'))
  render(<RightToolsEntryMenu {...props as unknown as ComponentProps<typeof RightToolsEntryMenu>} />)
  fireEvent.click(screen.getByRole('button', { name: en.entryRightTools }))
  fireEvent.click(screen.getByRole('menuitem', { name: en.entryCreate }))
  expect(props.prepareDraft).toHaveBeenCalledWith(en.entryRightToolsPrompt)
  expect((await screen.findByRole('alert')).textContent).toBe(en.entryCreateFailed)
})

it.each([false, 'rejected'] as const)('reports an unavailable plugin list and clears the notice (%s)', async (result) => {
  const props = actions(true)
  if (result === false) props.openPlugins.mockResolvedValueOnce(false)
  else props.openPlugins.mockRejectedValueOnce(new Error('connection closed'))
  vi.useFakeTimers()
  try {
    render(<SidebarEntryMenu {...props as unknown as ComponentProps<typeof SidebarEntryMenu>} wide />)
    fireEvent.click(screen.getByRole('button', { name: en.entrySidebar }))
    await act(async () => { fireEvent.click(screen.getByRole('menuitem', { name: en.entryBrowse })) })
    expect(screen.getByRole('alert').textContent).toBe(en.entryBrowseFailed)
    await act(async () => { await vi.advanceTimersByTimeAsync(15_000) })
    expect(screen.queryByRole('alert')).toBeNull()
  } finally { vi.useRealTimers() }
})
