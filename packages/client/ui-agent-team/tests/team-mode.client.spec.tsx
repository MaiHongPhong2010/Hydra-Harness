// @vitest-environment jsdom
import { useSyncExternalStore, type ComponentProps } from 'react'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { ConversationSnapshot, SessionId, SessionListState } from '@hydraharness/harness-client-runtime/client'
import { createController, type TeamRequest } from '../src/client/api.ts'
import { TeamModeSummary, TeamModePane, TeamDisableConfirmation } from '../src/client/TeamMode.tsx'
import { en } from '../src/client/locales.ts'
import type { TeamProjection } from '../src/client/types.ts'
import type {} from '../src/client/index.ts'

afterEach(cleanup)
const root = 'root' as SessionId
type SummaryProps = ComponentProps<typeof TeamModeSummary>
const t: SummaryProps['t'] = (key, params) => (en[key as keyof typeof en] ?? key).replace(/\{(\w+)\}/g, (match, name: string) => {
  const value = params?.[name]
  return typeof value === 'string' || typeof value === 'number' ? `${value}` : match
})

function fixture(send?: TeamRequest) {
  let team: TeamProjection | undefined
  const transport = vi.fn(send ?? (async (_method, args) => {
    if (typeof args.enabled === 'boolean') team = { enabled: args.enabled, tasks: [] }
    return { enabled: team?.enabled ?? false, tasks: [], hasUsedModel: false }
  }))
  const controller = createController(root, transport)
  const useCapability: SummaryProps['useCapability'] = selector => selector(useSyncExternalStore(
    listener => controller.source.subscribe(listener), () => controller.source.getSnapshot(),
  ))
  const props = {
    sessionId: root, useCapability, probe: controller.probe, select: controller.select,
    requestDisable: vi.fn(), locked: false, openPane: vi.fn(), t,
    useSession: selector => selector({ subagent: null } as ConversationSnapshot),
    useSessions: selector => selector({ byId: { [root]: { id: root } } } as unknown as SessionListState),
    useProjection: (() => team) as SummaryProps['useProjection'],
  } as SummaryProps
  return { props, transport, controller, setTeam(value: TeamProjection) { team = value } }
}

it('hides unavailable and child menus and reads the root projection without a mode cache', async () => {
  const f = fixture()
  const view = render(<TeamModeSummary {...f.props} />)
  expect(screen.queryByRole('menuitem')).toBeNull()
  await f.controller.probe()
  await screen.findByRole('menuitem', { name: 'Agent teamwork Off' })
  f.setTeam({ enabled: true, tasks: [] })
  view.rerender(<TeamModeSummary {...f.props} />)
  fireEvent.click(screen.getByRole('menuitem', { name: 'Agent teamwork On' }))
  expect(f.props.openPane).toHaveBeenCalledWith({ key: 'agent-team', title: 'Agent teamwork' })
  expect(f.transport).toHaveBeenCalledTimes(1)
  view.rerender(<TeamModeSummary {...f.props} useSessions={selector => selector({ byId: { [root]: { origin: 'subagent' } } } as unknown as SessionListState)} />)
  expect(screen.queryByRole('menuitem')).toBeNull()
})

it('waits for fresh metadata and an acknowledged mode save without optimistic checked state', async () => {
  let finish!: (value: unknown) => void
  const f = fixture(async method => method === 'setEnabled' ? new Promise((resolve) => { finish = resolve }) : { enabled: false, tasks: [], hasUsedModel: false })
  await f.controller.probe()
  render(<TeamModePane {...f.props} dismiss={vi.fn()} reportFailure={vi.fn()} />)
  const toggle = await screen.findByRole('switch', { name: 'Enable agent teamwork' })
  await waitFor(() => { expect(toggle.hasAttribute('disabled')).toBe(false) })
  fireEvent.click(toggle)
  expect(toggle.getAttribute('aria-checked')).toBe('false')
  expect(toggle.hasAttribute('disabled')).toBe(false)
  expect(toggle.getAttribute('aria-disabled')).toBe('true')
  expect(document.activeElement).toBe(toggle)
  fireEvent.click(toggle)
  expect(f.transport.mock.calls.filter(([method]) => method === 'setEnabled')).toHaveLength(1)
  f.setTeam({ enabled: true, tasks: [] })
  finish({ enabled: true, tasks: [], hasUsedModel: false })
  await waitFor(() => { expect(toggle.getAttribute('aria-checked')).toBe('true'); expect(toggle.getAttribute('aria-disabled')).toBe('false') })
})

it('keeps focus outside the switch while opening metadata is pending, then focuses the enabled switch', async () => {
  let reads = 0
  let finish!: (value: unknown) => void
  const f = fixture(async () => ++reads === 1
    ? { enabled: false, tasks: [], hasUsedModel: false }
    : new Promise((resolve) => { finish = resolve }))
  await f.controller.probe()
  render(<TeamModePane {...f.props} dismiss={vi.fn()} reportFailure={vi.fn()} />)
  const toggle = screen.getByRole('switch', { name: 'Enable agent teamwork' })
  expect(toggle.hasAttribute('disabled')).toBe(true)
  expect(document.activeElement).not.toBe(toggle)
  finish({ enabled: false, tasks: [], hasUsedModel: false })
  await waitFor(() => { expect(toggle.hasAttribute('disabled')).toBe(false); expect(document.activeElement).toBe(toggle) })
})

it('refreshes request history before requiring disable confirmation', async () => {
  const f = fixture(async () => ({ enabled: true, tasks: [], hasUsedModel: true }))
  f.setTeam({ enabled: true, tasks: [] })
  await f.controller.probe()
  const dismiss = vi.fn()
  render(<TeamModePane {...f.props} dismiss={dismiss} reportFailure={vi.fn()} />)
  const toggle = await screen.findByRole('switch', { name: 'Enable agent teamwork' })
  await waitFor(() => { expect(toggle.hasAttribute('disabled')).toBe(false) })
  fireEvent.click(toggle)
  await waitFor(() => { expect(f.props.requestDisable).toHaveBeenCalledOnce() })
  expect(dismiss).toHaveBeenCalledOnce()
  expect(f.transport.mock.calls.filter(([method]) => method === 'get')).toHaveLength(3)
  expect(f.transport.mock.calls.some(([method]) => method === 'setEnabled')).toBe(false)
})

it('retains the originating root and a failed confirmation until retry or cancel', async () => {
  const request = createSnapshotStore<SessionId | null>(root)
  const useDisableRequest: ComponentProps<typeof TeamDisableConfirmation>['useDisableRequest'] = selector => selector(useSyncExternalStore(
    listener => request.subscribe(listener), () => request.getSnapshot(),
  ))
  const cancel = vi.fn()
  const disable = vi.fn(async () => { throw new Error('Save unavailable') })
  const unusedHook = (): never => { throw new Error('The confirmation fixture does not read global state.') }
  render(<TeamDisableConfirmation useDisableRequest={useDisableRequest} disable={disable} cancel={cancel} t={t}
    useResource={unusedHook} useSessions={unusedHook} useWorkspaces={unusedHook} />)
  fireEvent.click(screen.getByRole('button', { name: 'Disable' }))
  expect((await screen.findByRole('alert')).textContent).toContain('Save unavailable')
  expect(disable).toHaveBeenCalledWith(root)
  expect(cancel).not.toHaveBeenCalled()
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
  expect(cancel).toHaveBeenCalledWith(root)
})


it('hides a child pane and an unsupported root and ignores metadata after unmount', async () => {
  const f = fixture()
  const view = render(<TeamModePane {...f.props}
    useSession={selector => selector({ subagent: {} } as ConversationSnapshot)} dismiss={vi.fn()} reportFailure={vi.fn()} />)
  expect(screen.queryByRole('switch')).toBeNull()
  view.rerender(<TeamModePane {...f.props} useSessions={selector => selector({ byId: { [root]: { origin: 'subagent' } } } as unknown as SessionListState)} dismiss={vi.fn()} reportFailure={vi.fn()} />)
  expect(screen.queryByRole('switch')).toBeNull()
  let finish!: (value: boolean | null) => void
  view.rerender(<TeamModePane {...f.props} probe={() => new Promise((resolve) => { finish = resolve })}
    dismiss={vi.fn()} reportFailure={vi.fn()} />)
  expect(screen.queryByRole('switch')).toBeNull()
  view.unmount()
  finish(false)
  await Promise.resolve()
})

it('acknowledges disabling before model use and reports unavailable or arbitrary failures', async () => {
  const f = fixture()
  f.setTeam({ enabled: true, tasks: [] })
  await f.controller.probe()
  const reportFailure = vi.fn()
  const probe = vi.fn<() => Promise<boolean | null>>().mockResolvedValue(false)
  const select = vi.fn(async () => {})
  const view = render(<TeamModePane {...f.props} probe={probe} select={select} dismiss={vi.fn()} reportFailure={reportFailure} />)
  const toggle = screen.getByRole('switch')
  await waitFor(() => { expect(toggle.hasAttribute('disabled')).toBe(false) })
  fireEvent.click(toggle)
  await waitFor(() => { expect(select).toHaveBeenCalledWith(false) })
  await waitFor(() => { expect(toggle.getAttribute('aria-disabled')).toBe('false') })
  probe.mockResolvedValueOnce(null)
  fireEvent.click(toggle)
  await waitFor(() => { expect(reportFailure).toHaveBeenCalledWith(expect.stringContaining('Team settings are unavailable.')) })
  probe.mockResolvedValue(false)
  select.mockRejectedValueOnce('offline')
  fireEvent.click(toggle)
  await waitFor(() => { expect(reportFailure).toHaveBeenCalledWith(expect.stringContaining('offline')) })
  view.unmount()
})

it('dismisses a successful confirmation and preserves arbitrary failure text for retry', async () => {
  const source = createSnapshotStore<SessionId | null>(null)
  const useDisableRequest: ComponentProps<typeof TeamDisableConfirmation>['useDisableRequest'] = selector => selector(useSyncExternalStore(listener => source.subscribe(listener), () => source.getSnapshot()))
  const cancel = vi.fn()
  let resolve!: () => void
  const disable = vi.fn<() => Promise<void>>().mockRejectedValueOnce('disconnected').mockImplementationOnce(() => new Promise((done) => { resolve = done }))
  const unused = (): never => { throw new Error('unused standard hook') }
  render(<TeamDisableConfirmation useDisableRequest={useDisableRequest} disable={disable} cancel={cancel} t={t}
    useResource={unused} useSessions={unused} useWorkspaces={unused} />)
  expect(screen.queryByRole('dialog')).toBeNull()
  source.set(root)
  fireEvent.click(await screen.findByRole('button', { name: 'Disable' }))
  expect((await screen.findByRole('alert')).textContent).toContain('disconnected')
  fireEvent.click(screen.getByRole('button', { name: 'Disable' }))
  fireEvent.keyDown(document, { key: 'Escape' })
  expect(cancel).not.toHaveBeenCalled()
  resolve()
  await waitFor(() => { expect(cancel).toHaveBeenCalledWith(root) })
})
