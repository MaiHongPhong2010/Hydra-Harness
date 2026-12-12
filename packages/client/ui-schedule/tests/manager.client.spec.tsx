// @vitest-environment jsdom
import { useSyncExternalStore, type ComponentProps } from 'react'
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { createController, type Request } from '../src/client/api.ts'
import { ScheduleSidebarAction } from '../src/client/ScheduleManager.tsx'
import { en, type ScheduleKey } from '../src/client/locales.ts'
import type { Task } from '../src/client/types.ts'

const task: Task = { id: 'task-1', title: 'Morning review', prompt: 'Inspect the diff', kind: 'every', everySeconds: 3600,
  scheduledAt: '2030-01-01T09:00:00Z', target: { kind: 'session', sessionId: 'session-1' }, status: 'active', updatedAt: '2029-12-01T00:00:00Z' }

afterEach(cleanup)

async function mount(send: Request, available = true) {
  const controller = createController((method, payload) => method === 'deliveryLimits'
    ? available ? Promise.resolve({}) : Promise.reject(new Error('unknown method')) : send(method, payload))
  await controller.probe()
  const openConversation = vi.fn()
  const unused = (): never => { throw new Error('unused standard hook') }
  const props = { wide: true, controller, openConversation,
    useResource: unused, useSessions: unused, useWorkspaces: unused,
    useCatalog: <T,>(selector: (value: ReturnType<typeof controller.source.getSnapshot>) => T) =>
      selector(useSyncExternalStore(controller.source.subscribe, controller.source.getSnapshot)),
    t: (key: ScheduleKey) => en[key],
  } as ComponentProps<typeof ScheduleSidebarAction>
  render(<ScheduleSidebarAction {...props} />)
  if (available) fireEvent.click(screen.getByRole('button', { name: en.open }))
  return { controller, openConversation }
}

it('shows no manager entry on a Host without native Schedule', async () => {
  const send = vi.fn()
  await mount(send, false)
  expect(screen.queryByRole('button', { name: en.open })).toBeNull()
  expect(send).not.toHaveBeenCalled()
})

it('retains a conflicted draft, reviews changed groups, and saves the latest revision', async () => {
  let current = task
  let conflict = true
  const send: Request = vi.fn(async (method, payload) => {
    if (method === 'catalog') return [current]
    if (method === 'edit' && conflict) {
      conflict = false; current = { ...task, title: 'Renamed elsewhere', updatedAt: '2029-12-02T00:00:00Z' }
      throw new Error('stale task revision')
    }
    expect(payload).toEqual({ id: task.id, action: 'update', patch: { prompt: 'My retained draft' }, expectedUpdatedAt: current.updatedAt })
    current = { ...current, prompt: 'My retained draft' }
    return current
  })
  await mount(send)
  fireEvent.click(await screen.findByRole('button', { name: /Morning review/ }))
  fireEvent.change(screen.getByLabelText(en.prompt), { target: { value: 'My retained draft' } })
  fireEvent.click(screen.getByRole('button', { name: en.save }))
  await screen.findByText('stale task revision')
  expect(screen.getByLabelText<HTMLTextAreaElement>(en.prompt).value).toBe('My retained draft')
  expect(screen.getByRole<HTMLButtonElement>('button', { name: en.save }).disabled).toBe(true)
  fireEvent.click(screen.getByRole('button', { name: en.review }))
  expect(screen.getByLabelText<HTMLInputElement>(en.name).value).toBe('Renamed elsewhere')
  fireEvent.click(screen.getByRole('button', { name: en.save }))
  await screen.findByText(en.saved)
})

it('requires confirmation before deleting and keeps delivery history snapshots', async () => {
  let tasks = [task]
  const send: Request = vi.fn(async (method, payload) => {
    if (method === 'catalog') return tasks
    if (method === 'history') return { id: task.id, records: [{ scheduledAt: task.scheduledAt, deliveredAt: task.scheduledAt,
      targetSessionId: 'session-old', messageId: 'receipt-1', prompt: 'Original delivered instruction' }] }
    expect(payload).toEqual({ id: task.id, action: 'delete', expectedUpdatedAt: task.updatedAt })
    tasks = []; return { id: task.id, deleted: true }
  })
  const { openConversation } = await mount(send)
  fireEvent.click(await screen.findByRole('button', { name: /Morning review/ }))
  fireEvent.click(screen.getByRole('button', { name: en.history }))
  await screen.findByText('Original delivered instruction')
  fireEvent.click(within(screen.getByRole('region', { name: en.history })).getByRole('button', { name: en.openConversation }))
  expect(openConversation).toHaveBeenCalledWith('session-old')
  fireEvent.click(screen.getByRole('button', { name: en.delete }))
  fireEvent.click(screen.getByRole('button', { name: en.cancel }))
  expect(tasks).toHaveLength(1)
  fireEvent.click(screen.getByRole('button', { name: en.delete }))
  const confirmation = screen.getByRole('dialog', { name: en.deleteTitle })
  fireEvent.click(within(confirmation).getByRole('button', { name: en.delete }))
  await waitFor(() =>{  expect(tasks).toHaveLength(0) })
})

it('holds task edits and lifecycle actions while delivery is active', async () => {
  await mount(async () => [{ ...task, executionActive: true }])
  fireEvent.click(await screen.findByRole('button', { name: /Morning review/ }))
  expect((screen.getByLabelText(en.prompt)).matches(':disabled')).toBe(true)
  for (const label of [en.save, en.pause, en.run, en.delete]) {
    expect(screen.getByRole<HTMLButtonElement>('button', { name: label }).disabled).toBe(true)
  }
  expect(screen.getByText(en.active)).toBeDefined()
})
