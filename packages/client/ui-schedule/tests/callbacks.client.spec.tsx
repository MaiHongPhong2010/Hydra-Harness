// @vitest-environment jsdom
import { useSyncExternalStore, createElement, type ComponentProps, type MouseEvent } from 'react'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { createController } from '../src/client/api.ts'
import { ScheduleHeaderAction, ScheduleSidebarAction } from '../src/client/ScheduleManager.tsx'
import { en } from '../src/client/locales.ts'
import type { Task } from '../src/client/types.ts'

const capture = vi.hoisted(() => ({ clicks: new Map<string, () => void>(), closes: new Map<string, () => void>() }))
vi.mock('../src/client/ScheduleManager.module.css', () => ({ default: {} }))
vi.mock('@hydraharness/harness-client-ui-primitives', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@hydraharness/harness-client-ui-primitives')>()
  return { ...actual,
    Button: (props: ComponentProps<typeof actual.Button>) => {
      capture.clicks.set(typeof props.children === 'string' ? props.children : '', () => { props.onClick?.({} as MouseEvent<HTMLButtonElement>) })
      return createElement(actual.Button, props)
    },
    Modal: (props: ComponentProps<typeof actual.Modal>) => {
      capture.closes.set(props.title, props.onClose)
      return createElement(actual.Modal, props)
    },
  }
})
afterEach(() => { cleanup(); capture.clicks.clear(); capture.closes.clear() })

it('keeps creation and modal callbacks safe while a save is invalid, pending or acknowledged', async () => {
  let finish!: (value: unknown) => void
  const send = vi.fn(async (method: string) => method === 'create'
    ? new Promise((resolve) => { finish = resolve }) : method === 'deliveryLimits' ? {} : [])
  const controller = createController(send)
  await controller.probe()
  const unused = (): never => { throw new Error('unused hook') }
  const props = { sessionId: 'root', controller, openConversation: vi.fn(),
    useCatalog: <T,>(selector: (value: ReturnType<typeof controller.source.getSnapshot>) => T) =>
      selector(useSyncExternalStore(controller.source.subscribe, controller.source.getSnapshot)),
    t: (key: keyof typeof en) => en[key], useResource: unused, useSessions: unused, useWorkspaces: unused,
  } as ComponentProps<typeof ScheduleHeaderAction>
  render(<ScheduleHeaderAction {...props} />)
  fireEvent.click(screen.getByRole('button', { name: en.open }))
  fireEvent.click(screen.getByRole('button', { name: en.new }))
  capture.clicks.get(en.save)?.()
  expect(send.mock.calls.some(([method]) => method === 'create')).toBe(false)
  fireEvent.change(screen.getByLabelText(en.name), { target: { value: 'Future' } })
  fireEvent.change(screen.getByLabelText(en.prompt), { target: { value: 'Instruction' } })
  fireEvent.change(screen.getByLabelText(en.timing), { target: { value: 'after' } })
  fireEvent.click(screen.getByRole('button', { name: en.save }))
  await screen.findByRole('button', { name: en.saving })
  capture.closes.get(en.title)?.()
  capture.closes.get(en.deleteTitle)?.()
  expect(screen.getByRole('dialog', { name: en.title })).toBeTruthy()
  finish({ id: 'new-id' })
  await screen.findByText(en.saved)
  capture.closes.get(en.title)?.()
  await waitFor(() => { expect(screen.queryByRole('dialog')).toBeNull() })
})

it('refuses a retained delete action after its task disappears and renders the compact sidebar entry', async () => {
  const task: Task = { id: 'gone', title: 'Task disappearing', prompt: 'Read', kind: 'after', afterSeconds: 1,
    target: { kind: 'new' }, scheduledAt: '2040-01-01T00:00:00Z', status: 'active' }
  let tasks = [task]
  const send = vi.fn(async (method: string) => method === 'deliveryLimits' ? {} : tasks)
  const controller = createController(send)
  await controller.probe()
  const unused = (): never => { throw new Error('unused hook') }
  render(<ScheduleSidebarAction wide={false} controller={controller} openConversation={vi.fn()}
    useCatalog={selector => selector(useSyncExternalStore(controller.source.subscribe, controller.source.getSnapshot))}
    t={(key) => { const dictionary: Readonly<Record<string, string>> = en; return dictionary[key] ?? key }}
    useResource={unused} useSessions={unused} useWorkspaces={unused} />)
  expect(screen.getByRole('button', { name: en.open }).textContent).toBe('')
  fireEvent.click(screen.getByRole('button', { name: en.open }))
  fireEvent.click(await screen.findByRole('button', { name: /Task disappearing/ }))
  fireEvent.click(screen.getByRole('button', { name: en.delete }))
  tasks = []
  await controller.refresh()
  await screen.findByText(en.missing)
  capture.clicks.get(en.delete)?.()
  expect(send.mock.calls.some(([method]) => method === 'edit')).toBe(false)
  expect(screen.getByRole('dialog', { name: en.deleteTitle })).toBeTruthy()
})
