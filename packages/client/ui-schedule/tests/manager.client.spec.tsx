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
  const view = render(<ScheduleSidebarAction {...props} />)
  if (available) fireEvent.click(screen.getByRole('button', { name: en.open }))
  return { controller, openConversation, view }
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


it('creates a new task through each timing and target control and discards without saving', async () => {
  const send = vi.fn<Request>(async method => method === 'catalog' ? [] : { id: 'created' })
  await mount(send)
  fireEvent.click(screen.getByRole('button', { name: en.new }))
  fireEvent.change(screen.getByLabelText(en.name), { target: { value: 'New task' } })
  fireEvent.change(screen.getByLabelText(en.prompt), { target: { value: 'New instruction' } })
  fireEvent.change(screen.getByLabelText(en.date), { target: { value: '2040-01-01T09:00:00' } })
  for (const kind of ['after', 'every', 'daily', 'weekly', 'cron', 'rrule']) {
    fireEvent.change(screen.getByLabelText(en.timing), { target: { value: kind } })
    if (kind === 'after' || kind === 'every') fireEvent.change(screen.getByLabelText(en.seconds), { target: { value: '120' } })
    if (kind === 'daily' || kind === 'weekly') fireEvent.change(screen.getByLabelText(en.time), { target: { value: '10:30:00' } })
    if (kind === 'weekly') {
      fireEvent.click(screen.getByLabelText('Tue'))
      fireEvent.click(screen.getByLabelText('Mon'))
    }
    if (kind === 'daily' || kind === 'weekly' || kind === 'cron') {
      const zone = screen.getByLabelText<HTMLInputElement>(en.zone)
      const next = zone.value === 'UTC' ? 'Asia/Ho_Chi_Minh' : 'UTC'
      fireEvent.change(zone, { target: { value: next } })
      expect(zone.value).toBe(next)
    }
    if (kind === 'cron') fireEvent.change(screen.getByLabelText(en.expression), { target: { value: '0 10 * * *' } })
    if (kind === 'rrule') fireEvent.change(screen.getByLabelText(en.rule), { target: { value: 'DTSTART:20400101T090000Z\nRRULE:FREQ=DAILY' } })
  }
  fireEvent.change(screen.getByLabelText(en.destination), { target: { value: 'session' } })
  fireEvent.change(screen.getByLabelText(en.conversation), { target: { value: 'chosen' } })
  fireEvent.change(screen.getByLabelText(en.destination), { target: { value: 'new' } })
  fireEvent.change(screen.getByLabelText(en.directory), { target: { value: '/work' } })
  fireEvent.change(screen.getByLabelText(en.preset), { target: { value: 'code' } })
  fireEvent.click(screen.getByRole('button', { name: en.save }))
  await screen.findByText(en.saved)
  expect(send).toHaveBeenCalledWith('create', expect.objectContaining({ title: 'New task', target: { kind: 'new', create: { cwd: '/work', agentPreset: 'code' } } }))
  fireEvent.click(screen.getByRole('button', { name: en.new }))
  fireEvent.click(screen.getByRole('button', { name: en.discard }))
  expect(screen.queryByLabelText(en.prompt)).toBeNull()
  fireEvent.keyDown(document, { key: 'Escape' })
  expect(screen.queryByRole('dialog')).toBeNull()
})

it('filters tasks, reads older deliveries and keeps unrelated drafts while changing selection', async () => {
  const ended: Task = { ...task, id: 'ended', title: 'Ended task', status: 'ended', target: { kind: 'new' }, lastDelivery: { targetSessionId: 'delivered' } }
  const send = vi.fn<Request>(async (method, args) => {
    if (method === 'catalog') return [task, ended]
    if (method === 'history') return args.before ? { records: [{ prompt: 'Older' }] }
      : { records: [null, { scheduledAt: 'earlier', prompt: 'First', targetSessionId: 'destination' }, {}], nextBefore: 'cursor' }
    return {}
  })
  const { openConversation } = await mount(send)
  fireEvent.change(screen.getByLabelText('Task status'), { target: { value: 'all' } })
  fireEvent.change(screen.getByLabelText(en.search), { target: { value: 'missing' } })
  await screen.findByText(en.empty)
  fireEvent.change(screen.getByLabelText(en.search), { target: { value: '' } })
  fireEvent.click(await screen.findByRole('button', { name: /Morning review/ }))
  fireEvent.change(screen.getByLabelText(en.prompt), { target: { value: 'Retained' } })
  fireEvent.click(screen.getByRole('button', { name: /Ended task/ }))
  fireEvent.click(screen.getByRole('button', { name: en.openConversation }))
  expect(openConversation).toHaveBeenCalledWith('delivered')
  fireEvent.click(screen.getByRole('button', { name: en.open }))
  fireEvent.click(screen.getByRole('button', { name: /Morning review/ }))
  expect(screen.getByLabelText<HTMLTextAreaElement>(en.prompt).value).toBe('Retained')
  fireEvent.click(screen.getByRole('button', { name: en.history }))
  await screen.findByText('First')
  fireEvent.click(screen.getByRole('button', { name: en.more }))
  await screen.findByText('Older')
  expect(send).toHaveBeenCalledWith('history', { id: task.id, limit: 20, before: 'cursor' })
  fireEvent.click(screen.getByRole('button', { name: en.refresh }))
})

it('runs and pauses tasks, preserves pending execution notices and confirms inactive deletion', async () => {
  let current: Task = { ...task }
  delete current.updatedAt
  let run = 0
  const send = vi.fn<Request>(async (method) => {
    if (method === 'catalog') return [current, { ...task, id: 'ended', title: 'Done', status: 'ended' }]
    if (method === 'run') return ++run === 1 ? { code: 'schedule_execution_pending' } : { code: 'schedule_run_refused' }
    if (method === 'edit') { current = { ...current, status: current.status === 'active' ? 'paused' : 'active' }; return current }
    return { deleted: 1 }
  })
  await mount(send)
  fireEvent.click(await screen.findByRole('button', { name: /Morning review/ }))
  fireEvent.click(screen.getByRole('button', { name: en.run }))
  await screen.findByText(en.pending)
  fireEvent.click(screen.getByRole('button', { name: en.run }))
  await screen.findByText('schedule run refused')
  fireEvent.click(screen.getByRole('button', { name: en.pause }))
  await screen.findByRole('button', { name: en.resume })
  fireEvent.click(screen.getByRole('button', { name: en.resume }))
  await screen.findByRole('button', { name: en.pause })
  fireEvent.click(screen.getByRole('button', { name: en.clear }))
  fireEvent.keyDown(document, { key: 'Escape' })
  expect(screen.queryByRole('dialog', { name: en.clearTitle })).toBeNull()
  fireEvent.click(screen.getByRole('button', { name: en.clear }))
  fireEvent.click(within(screen.getByRole('dialog', { name: en.clearTitle })).getByRole('button', { name: en.delete }))
  await screen.findByText(en.deleted)
  expect(send).toHaveBeenCalledWith('deleteInactive', {})
})

it('updates a pristine draft after external revision and refuses edits after removal', async () => {
  let current: Task[] = [task]
  const { controller } = await mount(async () => current)
  fireEvent.click(await screen.findByRole('button', { name: /Morning review/ }))
  current = [{ ...task, title: 'Updated', updatedAt: '2030-01-02T00:00:00Z', deliveryFloorEndsAt: '2099-01-01T00:00:00Z' }]
  await controller.refresh()
  await waitFor(() => { expect(screen.getByLabelText<HTMLInputElement>(en.name).value).toBe('Updated') })
  expect(screen.getByRole<HTMLButtonElement>('button', { name: en.run }).disabled).toBe(true)
  current = []
  await controller.refresh()
  await screen.findByText(en.missing)
  expect(screen.getByRole<HTMLButtonElement>('button', { name: en.save }).disabled).toBe(true)
})

it('ignores late delivery reads and surfaces malformed or rejected delivery history', async () => {
  const pending: ((value: unknown) => void)[] = []
  let rejectHistory = false
  const send = vi.fn<Request>(async (method) => {
    if (method === 'catalog') return [task]
    if (rejectHistory) throw 'offline'
    return new Promise((resolve) => { pending.push(resolve) })
  })
  const { view } = await mount(send)
  fireEvent.click(await screen.findByRole('button', { name: /Morning review/ }))
  fireEvent.click(screen.getByRole('button', { name: en.history }))
  fireEvent.click(screen.getByRole('button', { name: en.new }))
  pending[0]?.({ records: [{ prompt: 'Stale' }] })
  await Promise.resolve()
  expect(screen.queryByText('Stale')).toBeNull()
  fireEvent.click(screen.getByRole('button', { name: /Morning review/ }))
  fireEvent.click(screen.getByRole('button', { name: en.history }))
  pending[1]?.({ records: 'invalid' })
  await screen.findByText('Unable to load delivery records.')
  rejectHistory = true
  fireEvent.click(screen.getByRole('button', { name: en.history }))
  await screen.findByText('Unable to complete this request.')
  rejectHistory = false
  fireEvent.click(screen.getByRole('button', { name: en.history }))
  pending[2]?.({ records: [] })
  await screen.findByText(en.noHistory)
  fireEvent.click(screen.getByRole('button', { name: en.history }))
  view.unmount()
  pending[3]?.({ records: [] })
  await Promise.resolve()
})


it('keeps a newer editor state after an obsolete delivery request rejects', async () => {
  let fail!: (reason: Error) => void
  let pending = true
  let tasks = [task]
  const { controller } = await mount(async method => method === 'catalog' ? tasks
    : pending ? new Promise((_resolve, reject) => { fail = reject }) : { records: [], nextBefore: 'older' })
  fireEvent.click(await screen.findByRole('button', { name: /Morning review/ }))
  fireEvent.click(screen.getByRole('button', { name: en.history }))
  fireEvent.click(screen.getByRole('button', { name: en.new }))
  fail(new Error('Stale history error'))
  await Promise.resolve()
  expect(screen.queryByText('Stale history error')).toBeNull()
  pending = false
  fireEvent.click(screen.getByRole('button', { name: /Morning review/ }))
  fireEvent.click(screen.getByRole('button', { name: en.history }))
  await screen.findByRole('button', { name: en.more })
  tasks = []
  await controller.refresh()
  await screen.findByText(en.missing)
  fireEvent.click(screen.getByRole('button', { name: en.more }))
  expect(screen.getByText(en.noHistory)).toBeTruthy()
})


it('retains pending deletion confirmation and reports refresh failures in the shared catalog', async () => {
  let failed = false
  let deleting = 0
  const { controller } = await mount(async (method) => {
    if (method === 'catalog') return failed ? null : [{ ...task, status: 'ended' }]
    return ++deleting === 1 ? { code: 'schedule_execution_pending' } : null
  })
  await waitFor(() => { expect(screen.getByRole<HTMLButtonElement>('button', { name: en.clear }).disabled).toBe(false) })
  fireEvent.click(screen.getByRole('button', { name: en.clear }))
  fireEvent.click(within(screen.getByRole('dialog', { name: en.clearTitle })).getByRole('button', { name: en.delete }))
  await screen.findByText(en.pending)
  expect(screen.getByRole('dialog', { name: en.clearTitle })).toBeTruthy()
  fireEvent.click(within(screen.getByRole('dialog', { name: en.clearTitle })).getByRole('button', { name: en.delete }))
  await screen.findByText(en.deleted)
  failed = true
  await controller.refresh()
  await screen.findByText('Invalid Schedule catalog.')
})


it('retains the draft while a save is pending or lacks an acknowledged task identity', async () => {
  const replies: unknown[] = [{ id: task.id, code: 'schedule_execution_pending' }, null, {}, { id: 3 }, { id: task.id }]
  await mount(async method => method === 'catalog' ? [task] : replies.shift())
  fireEvent.click(await screen.findByRole('button', { name: /Morning review/ }))
  fireEvent.change(screen.getByLabelText(en.prompt), { target: { value: 'Retain until acknowledged' } })
  fireEvent.click(screen.getByRole('button', { name: en.save }))
  await screen.findByText(en.pending)
  expect(screen.getByLabelText<HTMLTextAreaElement>(en.prompt).value).toBe('Retain until acknowledged')
  for (let attempt = 0; attempt < 3; attempt++) {
    fireEvent.click(screen.getByRole('button', { name: en.save }))
    await screen.findByText(en.saved)
    expect(screen.getByLabelText<HTMLTextAreaElement>(en.prompt).value).toBe('Retain until acknowledged')
  }
  fireEvent.click(screen.getByRole('button', { name: en.save }))
  await waitFor(() => { expect(screen.queryByLabelText(en.prompt)).toBeNull() })
})
