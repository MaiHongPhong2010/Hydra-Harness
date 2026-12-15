// @vitest-environment jsdom
import { Context } from '@hydraharness/cordis'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { bindSnapshotSelector } from '@hydraharness/harness-client-test-runtime'
import type { SettingsNamespaceView } from '@hydraharness/harness-api-remotes/client'
import { SettingsSchemaService } from '@hydraharness/harness-client-ui-settings/src/client/schema.ts'
import { SettingsDescribeMirror } from '@hydraharness/harness-client-ui-settings/src/client/settings-mirror.ts'
import { PermissionRow, type PermissionRowProps } from '../src/client/PermissionRow.tsx'
import { en } from '../src/client/locales.ts'
import { PermissionPresetSettingsController } from '../src/client/settings-store.ts'
import type { PermissionSettingsState } from '../src/client/settings-store.ts'
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'

const schema = new SettingsSchemaService(new Context())

/** Controller over a real mirror derived from the same fake wire. */
function derivedController(api: { settings: object }) {
  const wire = api as never
  return new PermissionPresetSettingsController(new SettingsDescribeMirror(wire), wire, schema)
}

afterEach(cleanup)

const SCHEMA = {
  uid: 5,
  refs: {
    1: { type: 'const', value: 'read-only' },
    2: { type: 'const', value: 'workspace-write' },
    3: { type: 'const', value: 'danger-full-access' },
    4: { type: 'union', list: [1, 2, 3] },
    5: { type: 'object', dict: { defaultPreset: 4 } },
  },
}

function view(defaultPreset: string, revision = 0): SettingsNamespaceView {
  return {
    ns: 'permission',
    schema: SCHEMA,
    value: { defaultPreset },
    base: { defaultPreset: 'read-only' },
    applies: 'live',
    secrets: [],
    revision,
  }
}

function ok<T>(value: T) {
  return { rpcId: 'test', result: { ok: true as const, value } }
}

const dictionary: Record<string, string> = en
const t: PermissionRowProps['t'] = key => dictionary[key] ?? key
const runtime = {
  useSessions: (() => { throw new Error('unused') }) as never,
  useWorkspaces: (() => { throw new Error('unused') }) as never,
  useResource: (() => { throw new Error('unused') }) as never,
}

function mount(controller: PermissionPresetSettingsController, overrides: Partial<PermissionRowProps> = {}) {
  return render(
    <PermissionRow
      {...runtime}
      load={() => controller.load()}
      select={preset => controller.select(preset)}
      reset={() => controller.reset()}
      usePermission={bindSnapshotSelector(controller.store)}
      t={t}
      {...overrides}
    />,
  )
}

describe('PermissionRow', () => {
  it('describes project full access and keeps an unknown saved selection visibly unavailable', async () => {
    const store = createSnapshotStore<PermissionSettingsState>({ status: 'ready', error: null, writable: true, revision: 0,
      currentValue: 'not-in-roster', options: [], workspace: true })
    const props = { ...runtime, usePermission: bindSnapshotSelector(store), load: async () => {}, select: vi.fn(async () => {}), t }
    const rendered = render(<PermissionRow {...props} />)
    expect(screen.getByRole('button', { name: en.unavailable }).hasAttribute('disabled')).toBe(true)
    expect(screen.getByText(en['workspace.description'])).toBeTruthy()
    rendered.rerender(<PermissionRow {...props} fullAccess />)
    expect(screen.getByText(en['workspace.full'])).toBeTruthy()
    fireEvent.click(screen.getByRole('switch', { name: en['full.title'] }))
    expect(screen.getByText(en['workspace.confirm'])).toBeTruthy()
  })

  it('resets an already active inherited full-access preset without asking to enable it again', async () => {
    const store = createSnapshotStore<PermissionSettingsState>({ status: 'ready', error: null, writable: true, revision: 0,
      currentValue: 'danger-full-access', inheritedValue: 'danger-full-access', overridden: true,
      options: [{ id: 'danger-full-access', label: 'Auto-Pilot' }] })
    const reset = vi.fn(async () => {})
    render(<PermissionRow {...runtime} usePermission={bindSnapshotSelector(store)}
      load={async () => {}} select={async () => {}} reset={reset} t={t} />)
    fireEvent.click(screen.getByRole('button', { name: en.reset }))
    expect(reset).toHaveBeenCalledOnce()
    expect(screen.queryByRole('dialog')).toBeNull()
  })
  it('uses the full-access switch with confirmation and returns to workspace access when switched off', async () => {
    const mutate = vi.fn(async (request: { ops: { value: string }[] }) => ok(view(request.ops[0]!.value, 1)))
    const controller = derivedController({ settings: {
      describe: async () => ok({ writable: true, hasDocument: true, namespaces: [view('workspace-write')] }), mutate,
    } })
    mount(controller, { fullAccess: true })
    const toggle = await screen.findByRole('switch', { name: 'Full access' })
    await waitFor(() => { expect((toggle as HTMLButtonElement).disabled).toBe(false) })
    fireEvent.click(toggle)
    expect(mutate).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole('checkbox'))
    fireEvent.click(screen.getByRole('button', { name: 'Enable Auto-Pilot' }))
    await waitFor(() => { expect(toggle.getAttribute('aria-checked')).toBe('true') })
    expect(toggle.dataset.autoPilot).toBe('true')
    expect(screen.getByText(en['full.description'])).toBeDefined()
    fireEvent.click(toggle)
    await waitFor(() => { expect(toggle.getAttribute('aria-checked')).toBe('false') })
    expect(toggle.hasAttribute('data-auto-pilot')).toBe(false)
    expect(mutate.mock.calls.map(([request]) => request.ops[0]!.value)).toEqual(['danger-full-access', 'workspace-write'])
  })

  it('reports failed open chats, retries the accepted default and resets a normal override', async () => {
    const initial = { ...view('read-only'), user: { defaultPreset: 'read-only' } }
    const mutate = vi.fn()
      .mockResolvedValueOnce(ok({ ...view('workspace-write', 1), user: initial.user, permissionResults: [
        { sessionId: 'busy-chat', ok: false, error: 'Chat is busy' },
      ] }))
      .mockResolvedValueOnce(ok({ ...view('workspace-write', 2), user: initial.user }))
      .mockResolvedValueOnce(ok(view('read-only', 3)))
    const controller = derivedController({ settings: {
      describe: async () => ok({ writable: true, hasDocument: true, namespaces: [initial] }), mutate,
    } })
    mount(controller)
    fireEvent.click(await screen.findByRole('button', { name: 'Read only' }))
    fireEvent.click(screen.getByRole('menuitem', { name: 'Edit' }))
    expect((await screen.findByRole('alert')).textContent).toBe('Saved the default; 1 open session(s) still need updating.')
    expect(screen.getByText('busy-chat: Chat is busy')).toBeDefined()
    fireEvent.click(screen.getByRole('button', { name: 'Retry open chats' }))
    await waitFor(() => { expect(screen.queryByRole('alert')).toBeNull() })
    expect(mutate.mock.calls[1]![0]).toMatchObject({ ops: [{ op: 'set', path: ['defaultPreset'], value: 'workspace-write' }] })
    fireEvent.click(screen.getByRole('button', { name: 'Reset to inherited permission' }))
    await screen.findByRole('button', { name: 'Read only' })
    expect(mutate.mock.calls[2]![0]).toMatchObject({ ops: [{ op: 'unset', path: ['defaultPreset'] }] })
  })

  it('requires acknowledgement when resetting an override would enable full access', async () => {
    const inherited = { ...view('read-only'), base: { defaultPreset: 'danger-full-access' }, user: { defaultPreset: 'read-only' } }
    const mutate = vi.fn(async (_request: unknown) => ok({ ...view('danger-full-access', 1), base: inherited.base }))
    const controller = derivedController({ settings: {
      describe: async () => ok({ writable: true, hasDocument: true, namespaces: [inherited] }), mutate,
    } })
    mount(controller)
    await screen.findByRole('button', { name: 'Read only' })
    fireEvent.click(screen.getByRole('button', { name: 'Reset to inherited permission' }))
    expect(mutate).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole('checkbox'))
    fireEvent.click(screen.getByRole('button', { name: 'Enable Auto-Pilot' }))
    await waitFor(() => { expect(mutate).toHaveBeenCalledOnce() })
    expect(mutate.mock.calls[0]![0]).toMatchObject({ ops: [{ op: 'unset', path: ['defaultPreset'] }], applyPermissionToOpenSessions: true })
  })
  it('loads the descriptor, opens the menu, and selects a new default', async () => {
    const mutate = vi.fn(() => Promise.resolve(ok(view('workspace-write', 1))))
    const controller = derivedController({
      settings: {
        describe: () => Promise.resolve(ok({ writable: true, hasDocument: false, namespaces: [view('read-only')] })),
        mutate,
      },
    })
    mount(controller)
    const button = await screen.findByRole('button', { name: 'Read only' })
    expect(button.getAttribute('aria-expanded')).toBe('false')
    fireEvent.click(button)
    expect(button.getAttribute('aria-expanded')).toBe('true')
    fireEvent.keyDown(document, { key: 'Escape' })
    await waitFor(() => { expect(button.getAttribute('aria-expanded')).toBe('false') })
    fireEvent.click(button)
    fireEvent.click(button)
    expect(button.getAttribute('aria-expanded')).toBe('false')
    fireEvent.click(button)
    fireEvent.click(screen.getByRole('menuitem', { name: 'Read only' }))
    expect(mutate).not.toHaveBeenCalled()
    fireEvent.click(button)
    fireEvent.click(screen.getByRole('menuitem', { name: 'Edit' }))
    await screen.findByRole('button', { name: 'Edit' })
    expect(mutate).toHaveBeenCalledOnce()
  })

  it('requires explicit acknowledgement before saving full access', async () => {
    const mutate = vi.fn(() => Promise.resolve(ok(view('danger-full-access', 1))))
    const controller = derivedController({
      settings: {
        describe: () => Promise.resolve(ok({ writable: true, hasDocument: false, namespaces: [view('read-only')] })),
        mutate,
      },
    })
    mount(controller)
    fireEvent.click(await screen.findByRole('button', { name: 'Read only' }))
    fireEvent.click(screen.getByRole('menuitem', { name: 'Auto-Pilot' }))
    expect(mutate).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(screen.queryByRole('dialog', { name: 'Enable Auto-Pilot?' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Read only' }))
    fireEvent.click(screen.getByRole('menuitem', { name: 'Auto-Pilot' }))
    const dialog = screen.getByRole('dialog', { name: 'Enable Auto-Pilot?' })
    const enable = screen.getByRole('button', { name: 'Enable Auto-Pilot' })
    expect((enable as HTMLButtonElement).disabled).toBe(true)
    fireEvent.click(screen.getByRole('checkbox'))
    fireEvent.click(enable)
    await waitFor(() => { expect(mutate).toHaveBeenCalledOnce() })
    expect(dialog.isConnected).toBe(false)
    expect((await screen.findByRole('button', { name: 'Auto-Pilot' })).dataset.autoPilot).toBe('true')
  })

  it('hides an unavailable namespace and disables a read-only provider', async () => {
    const absent = derivedController({
      settings: {
        describe: () => Promise.resolve(ok({ writable: true, hasDocument: false, namespaces: [] })),
        mutate: vi.fn(),
      },
    })
    const rendered = mount(absent)
    await waitFor(() => { expect(rendered.container.textContent).toBe('') })
    rendered.unmount()

    const readonly = derivedController({
      settings: {
        describe: () => Promise.resolve(ok({ writable: false, hasDocument: false, namespaces: [view('read-only')] })),
        mutate: vi.fn(),
      },
    })
    mount(readonly)
    expect((await screen.findByRole('button', { name: 'Read only' })).hasAttribute('disabled')).toBe(true)
  })

  it('shows loading and a contained write error', async () => {
    const describe = Promise.withResolvers<ReturnType<typeof ok<{
      writable: boolean
      namespaces: SettingsNamespaceView[]
    }>>>()
    const controller = derivedController({
      settings: {
        describe: () => describe.promise,
        mutate: () => Promise.resolve({
          rpcId: 'test',
          result: {
            ok: false as const,
            error: { code: 'settings-conflict', message: 'changed elsewhere', details: {} },
          },
        }),
      },
    })
    mount(controller)
    expect((await screen.findByRole('button', { name: 'Loading' })).hasAttribute('disabled')).toBe(true)
    describe.resolve(ok({ writable: true, hasDocument: false, namespaces: [view('read-only')] }))
    const button = await screen.findByRole('button', { name: 'Read only' })
    fireEvent.click(button)
    fireEvent.click(screen.getByRole('menuitem', { name: 'Edit' }))
    expect((await screen.findByRole('alert')).textContent).toBe('changed elsewhere')
  })
})
