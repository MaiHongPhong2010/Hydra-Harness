// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { ProjectlessFolderRow } from '../src/client/ProjectlessFolderRow.tsx'
import type { DirectoryFlowOwnerProps } from '../src/client/contract/slots.ts'

afterEach(cleanup)

function setup(save: (path: string) => Promise<void>, available = true) {
  const props = {
    save,
    t: (message: string) => message,
    useTasks: (select: (value: unknown) => unknown) => select({ value: { root: '/old/folder' }, writable: true }),
    useDirectoryFlow: (select: (value: boolean) => boolean) => select(available),
    renderSlot: (_name: string, flow: DirectoryFlowOwnerProps) => flow.open ? <>
      <button onClick={() => { flow.onPicked('/new/folder') }}>Choose a fixture folder</button>
      <button onClick={flow.onCancel}>Cancel the fixture chooser</button>
    </> : null,
  } as unknown as Parameters<typeof ProjectlessFolderRow>[0]
  render(<ProjectlessFolderRow {...props} />)
}

it('opens the composed directory flow and saves its selected path', async () => {
  const save = vi.fn(async () => {})
  setup(save)
  fireEvent.click(screen.getByRole('button', { name: 'tasks.change' }))
  fireEvent.click(screen.getByRole('button', { name: 'Choose a fixture folder' }))
  await waitFor(() => { expect(save).toHaveBeenCalledWith('/new/folder') })
  await waitFor(() => { expect(screen.queryByText('Choose a fixture folder')).toBeNull() })
})

it('does not save on cancellation and reports a failed save in the setting', async () => {
  const save = vi.fn(async () => { throw new Error('fixture save failed') })
  setup(save)
  const change = screen.getByRole('button', { name: 'tasks.change' })
  fireEvent.click(change)
  fireEvent.click(screen.getByRole('button', { name: 'Cancel the fixture chooser' }))
  expect(save).not.toHaveBeenCalled()
  fireEvent.click(change)
  fireEvent.click(screen.getByRole('button', { name: 'Choose a fixture folder' }))
  await screen.findByText('fixture save failed')
})

it('does not offer a directory chooser when none is composed', () => {
  setup(vi.fn(async () => {}), false)
  expect(screen.queryByRole('button', { name: 'tasks.change' })).toBeNull()
})
