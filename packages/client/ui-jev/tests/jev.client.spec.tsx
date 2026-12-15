// @vitest-environment jsdom
/** Isolated Jev credential drafts within shared decision settings. */
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import type { ComponentProps } from 'react'
import { afterEach, expect, it, vi } from 'vitest'
import { Context, FiberState } from '@hydraharness/cordis'
import { JevProviderOption } from '../src/client/JevProviderOption.tsx'
import { apply } from '../src/client/index.ts'
import * as Host from '../src/index.ts'
import { en } from '../../ui-settings-models/src/client/locales.ts'

const controls = vi.hoisted(() => ({ dispatchDisabled: false }))
vi.mock('@hydraharness/harness-client-ui-primitives', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@hydraharness/harness-client-ui-primitives')>()
  return { ...actual, Button: (props: ComponentProps<typeof actual.Button>) =>
    <actual.Button {...props} disabled={props.disabled && !controls.dispatchDisabled} /> }
})

afterEach(() => { controls.dispatchDisabled = false; cleanup() })
function owner() {
  const snapshot = { status: 'ready', error: null, view: { namespaces: [
    { ns: 'jev', value: { apiKeyEnv: 'CUSTOM_JEV_KEY', model: 'jev-test' }, revision: 1 },
    { ns: 'browser-decisions', value: { enabled: true, provider: 'jev', model: '' }, revision: 7 },
  ] } }
  return { snapshot, props: { readOnly: false, credentials: {}, openSection: vi.fn(),
    useSessions: (() => { throw new Error('unused') }) as never,
    useWorkspaces: (() => { throw new Error('unused') }) as never,
    useResource: (() => { throw new Error('unused') }) as never,
    useSettings: ((select: (value: typeof snapshot) => unknown) => select(snapshot)) as never,
    t: ((key: keyof typeof en) => en[key]) as never,
    saveKey: vi.fn(async () => true),
  } }
}
it('boots the Host entry without browser services', async () => {
  const ctx = new Context()
  try { const fiber = ctx.plugin(Host); await fiber.await(); expect(fiber.state).toBe(FiberState.ACTIVE) }
  finally { await ctx.fiber.dispose() }
})
it.each([
  { enabled: false, provider: 'jev', model: '' },
  { enabled: true, provider: '', model: '' },
  { enabled: true, provider: 'jev', model: 'chat' },
])('keeps the dedicated Jev editor out of unrelated selections %o', (value) => {
  const p = owner()
  p.snapshot.view.namespaces[1]!.value = value
  render(<JevProviderOption {...p.props} />)
  expect(screen.queryByRole('button', { name: en.configureDecision })).toBeNull()
})
it('renders credentials without a second decision selector', () => {
  const p = owner()
  render(<JevProviderOption {...p.props} />)
  expect(screen.queryByLabelText(en.decisionModel)).toBeNull()
  expect(screen.queryByLabelText(en.keyInput)).toBeNull()
  expect(p.props.saveKey).not.toHaveBeenCalled()
  expect(screen.getByText('Model: jev-test')).toBeTruthy()
})
it.each(['idle', 'loading', 'ready', 'error'])('does not render a Jev editor without its settings namespace: %s', (status) => {
  const p = owner()
  render(<JevProviderOption {...p.props} useSettings={(() => ({ status, error: null })) as never} />)
  expect(screen.queryByText(en.decisionLoading)).toBeNull()
  expect(screen.queryByRole('button')).toBeNull()
  expect(screen.queryByRole('combobox')).toBeNull()
})
it('uses the existing key reference, retains a rejected draft, and clears it after acknowledgement', async () => {
  const p = owner()
  p.props.saveKey.mockResolvedValueOnce(false)
  render(<JevProviderOption {...p.props} />)
  fireEvent.click(screen.getByRole('button', { name: en.configureDecision }))
  fireEvent.change(screen.getByLabelText(en.keyInput), { target: { value: 'fixture-secret' } })
  fireEvent.click(screen.getByRole('button', { name: en.apply }))
  expect((await screen.findByRole('alert')).textContent).toBe(en.decisionKeyError)
  expect(screen.getByLabelText<HTMLInputElement>(en.keyInput).value).toBe('fixture-secret')
  fireEvent.click(screen.getByRole('button', { name: en.apply }))
  await screen.findByText(en.decisionKeySaved)
  expect(p.props.saveKey).toHaveBeenCalledWith('CUSTOM_JEV_KEY', 'fixture-secret')
  fireEvent.click(screen.getByRole('button', { name: en.configureDecision }))
  expect(screen.getByLabelText<HTMLInputElement>(en.keyInput).value).toBe('')
  fireEvent.click(screen.getByRole('button', { name: en.cancel }))
  expect(screen.queryByLabelText(en.keyInput)).toBeNull()
})
it('validates keys and contains upstream errors without exposing key material', async () => {
  const p = owner()
  p.props.saveKey.mockRejectedValue(new Error('secret upstream body'))
  render(<JevProviderOption {...p.props} />)
  fireEvent.click(screen.getByRole('button', { name: en.configureDecision }))
  fireEvent.click(screen.getByRole('button', { name: en.apply }))
  expect((await screen.findByRole('alert')).textContent).toBe(en.decisionKeyRequired)
  fireEvent.change(screen.getByLabelText(en.keyInput), { target: { value: 'secret' } })
  fireEvent.click(screen.getByRole('button', { name: en.apply }))
  await waitFor(() => { expect(screen.getByRole('alert').textContent).toBe(en.decisionKeyError) })
})

it('blocks credential submission while read-only or awaiting its acknowledgement', async () => {
  const p = owner()
  const pending = Promise.withResolvers<boolean>()
  p.props.saveKey.mockReturnValueOnce(pending.promise)
  const view = render(<JevProviderOption {...p.props} />)
  fireEvent.click(screen.getByRole('button', { name: en.configureDecision }))
  fireEvent.change(screen.getByLabelText(en.keyInput), { target: { value: 'fixture-key' } })
  view.rerender(<JevProviderOption {...p.props} readOnly />)
  fireEvent.click(screen.getByRole('button', { name: en.apply }))
  expect(p.props.saveKey).not.toHaveBeenCalled()
  view.rerender(<JevProviderOption {...p.props} />)
  fireEvent.click(screen.getByRole('button', { name: en.apply }))
  const saving = screen.getByRole<HTMLButtonElement>('button', { name: en.saving })
  expect(saving.disabled).toBe(true)
  fireEvent.click(saving)
  expect(p.props.saveKey).toHaveBeenCalledExactlyOnceWith('CUSTOM_JEV_KEY', 'fixture-key')
  pending.resolve(true)
  await screen.findByText(en.decisionKeySaved)
})
it('guards an open credential editor when settings disappear or submission is unavailable', async () => {
  const p = owner()
  const namespaces = p.snapshot.view.namespaces
  const pending = Promise.withResolvers<boolean>()
  p.props.saveKey.mockReturnValueOnce(pending.promise)
  const view = render(<JevProviderOption {...p.props} />)
  fireEvent.click(screen.getByRole('button', { name: en.configureDecision }))
  fireEvent.change(screen.getByLabelText(en.keyInput), { target: { value: 'retained-draft' } })
  controls.dispatchDisabled = true
  p.snapshot.view.namespaces = namespaces.filter(row => row.ns !== 'jev')
  view.rerender(<JevProviderOption {...p.props} />)
  expect(screen.queryByLabelText(en.keyInput)).toBeNull()
  expect(p.props.saveKey).not.toHaveBeenCalled()
  p.snapshot.view.namespaces = namespaces
  view.rerender(<JevProviderOption {...p.props} readOnly />)
  expect(screen.getByLabelText<HTMLInputElement>(en.keyInput).value).toBe('retained-draft')
  fireEvent.click(screen.getByRole('button', { name: en.apply }))
  expect(p.props.saveKey).not.toHaveBeenCalled()
  view.rerender(<JevProviderOption {...p.props} />)
  fireEvent.click(screen.getByRole('button', { name: en.apply }))
  fireEvent.click(screen.getByRole('button', { name: en.saving }))
  expect(p.props.saveKey).toHaveBeenCalledExactlyOnceWith('CUSTOM_JEV_KEY', 'retained-draft')
  pending.resolve(true)
  await screen.findByText(en.decisionKeySaved)
})

it('shows unavailable settings and keeps read-only controls disabled', () => {
  const p = owner()
  const view = render(<JevProviderOption {...p.props} credentials={{ CUSTOM_JEV_KEY: { configured: true } } as never} readOnly />)
  expect(screen.getByText(en.credentialConfigured)).toBeTruthy()
  expect(screen.getByRole<HTMLButtonElement>('button', { name: en.configureDecision }).disabled).toBe(true)
  view.rerender(<JevProviderOption {...p.props} useSettings={(() => ({ ...p.snapshot, status: 'loading', error: 'offline' })) as never} />)
  expect(screen.getByText(en.decisionLoading)).toBeTruthy()
  view.rerender(<JevProviderOption {...p.props} useSettings={(() => ({ ...p.snapshot, status: 'error', error: 'offline' })) as never} />)
  expect(screen.getByText(en.decisionSettingsUnavailable)).toBeTruthy()
  fireEvent.click(screen.getByRole('button', { name: en.managePlugins }))
  expect(p.props.openSection).toHaveBeenCalledWith('plugins')
})
it('registers the credential contribution without owning decision preference writes', async () => {
  const register = vi.fn()
  const inject = vi.fn((_: string, factory: () => unknown) => factory())
  const acceptView = vi.fn()
  const set = vi.fn().mockResolvedValueOnce({ result: { ok: true } }).mockResolvedValueOnce({ result: { ok: false } })
  apply({ get: () => ({ api: { credentials: { set } } }),
    settingsScope: { describe: () => ({ acceptView }) }, slots: { inject, register } } as never)
  expect(inject).toHaveBeenCalledWith('settings.models.decision', expect.any(Function))
  const spec = register.mock.calls[0]?.[0] as { inject: () => {
    saveKey: (ref: string, value: string) => Promise<boolean>
  } }
  await expect(spec.inject().saveKey('JEV_KEY', 'secret')).resolves.toBe(true)
  await expect(spec.inject().saveKey('JEV_KEY', 'secret')).resolves.toBe(false)
  expect(spec.inject()).not.toHaveProperty('saveEnabled')
})
