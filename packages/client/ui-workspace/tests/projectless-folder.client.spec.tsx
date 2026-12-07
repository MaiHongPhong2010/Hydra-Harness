// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { ProjectlessFolderRow } from '../src/client/ProjectlessFolderRow.tsx'
import type { DirectoryFlowOwnerProps } from '../src/client/contract/slots.ts'

afterEach(cleanup)

function setup(save: (path: string) => Promise<void>, available = true,
  overrides: Partial<Parameters<typeof ProjectlessFolderRow>[0]> = {}) {
  const props = {
    save,
    t: (message: string) => message,
    useTasks: (select: (value: unknown) => unknown) => select({ value: { root: '/old/folder' }, writable: true }),
    useDirectoryFlow: (select: (value: boolean) => boolean) => select(available),
    renderSlot: (_name: string, flow: DirectoryFlowOwnerProps) => flow.open ? <>
      <button onClick={() => { flow.onPicked('/new/folder') }}>Choose a fixture folder</button>
      <button onClick={flow.onCancel}>Cancel the fixture chooser</button>
      <button onClick={() => { flow.onError('Directory unavailable') }}>Refuse the fixture chooser</button>
    </> : null,
    ...overrides,
  } as unknown as Parameters<typeof ProjectlessFolderRow>[0]
  const view = render(<ProjectlessFolderRow {...props} />)
  return { view, props }
}

it('opens the composed directory flow and saves its selected path', async () => {
  const save = vi.fn(async () => {})
  setup(save)
  fireEvent.click(screen.getByRole('button', { name: 'tasks.change' }))
  fireEvent.click(screen.getByRole('button', { name: 'Choose a fixture folder' }))
  await waitFor(() => { expect(save).toHaveBeenCalledWith('/new/folder') })
  await waitFor(() => { expect(screen.queryByText('Choose a fixture folder')).toBeNull() })
})

it.each([new Error('fixture save failed'), 'fixture save failed'])('does not save on cancellation and reports a failed save: %s', async (failure) => {
  const save = vi.fn(async () => { throw failure })
  setup(save)
  const change = screen.getByRole('button', { name: 'tasks.change' })
  fireEvent.click(change)
  fireEvent.click(screen.getByRole('button', { name: 'Cancel the fixture chooser' }))
  expect(save).not.toHaveBeenCalled()
  fireEvent.click(change)
  fireEvent.click(screen.getByRole('button', { name: 'Choose a fixture folder' }))
  await screen.findByText('fixture save failed')
})

it('saves a typed storage root after leaving the field', async () => {
  const save = vi.fn(async () => {})
  setup(save)
  const input = screen.getByRole('textbox', { name: 'tasks.title' })
  fireEvent.change(input, { target: { value: '/typed/folder' } })
  fireEvent.blur(input)
  await screen.findByText('tasks.applies')
  expect(save).toHaveBeenCalledExactlyOnceWith('/typed/folder')
})

it('reports chooser failures and retires an open chooser when its contribution disappears', async () => {
  const save = vi.fn(async () => {})
  const { view, props } = setup(save)
  fireEvent.click(screen.getByRole('button', { name: 'tasks.change' }))
  fireEvent.click(screen.getByRole('button', { name: 'Refuse the fixture chooser' }))
  expect(screen.getByRole('alert').textContent).toBe('Directory unavailable')
  expect(save).not.toHaveBeenCalled()
  fireEvent.click(screen.getByRole('button', { name: 'tasks.change' }))
  expect(screen.queryByRole('alert')).toBeNull()
  view.rerender(<ProjectlessFolderRow {...props} useDirectoryFlow={select => select(false)} />)
  expect(screen.queryByRole('button', { name: 'Choose a fixture folder' })).toBeNull()
  expect(screen.queryByRole('button', { name: 'tasks.change' })).toBeNull()
  view.rerender(<ProjectlessFolderRow {...props} />)
  expect(screen.queryByRole('button', { name: 'Choose a fixture folder' })).toBeNull()
})

it('does not offer a directory chooser when none is composed', () => {
  setup(vi.fn(async () => {}), false)
  expect(screen.queryByRole('button', { name: 'tasks.change' })).toBeNull()
})

it('hides an unavailable task-root setting', () => {
  setup(vi.fn(async () => {}), true, { useTasks: select => select({ value: undefined } as never) })
  expect(screen.queryByRole('textbox')).toBeNull()
  expect(screen.queryByRole('button', { name: 'tasks.change' })).toBeNull()
})
