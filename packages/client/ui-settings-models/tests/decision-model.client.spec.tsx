// @vitest-environment jsdom
/** Decision choices preserve exact provider routes and acknowledged preferences. */
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import type { SettingsNamespaceView } from '@hydraharness/harness-api-remotes/client'
import { DecisionModel } from '../src/client/DecisionModel.tsx'
import { en } from '../src/client/locales.ts'

afterEach(cleanup)
const ok = <T,>(value: T) => ({ result: { ok: true, value } })
const groups = ['first', 'second', 'unconfigured', 'jev'].map(id => ({ id, name: id, models: [
  { id: 'same', name: 'Shared model', endpoints: ['messages'] },
  { id: 'unnamed', name: '' },
  { id: 'image', name: 'Image', endpoints: ['images/generations'] },
  { id: 'video', name: 'Video', endpoints: ['videos'] },
  { id: 'gpt-image-1', name: 'Inferred image' },
] }))
function owner(value = { enabled: false, provider: 'first', model: 'same' }) {
  const namespace = { ns: 'browser-decisions', value, revision: 7, schema: {}, secrets: [], applies: 'live' } as SettingsNamespaceView
  return { namespace, groups, unavailableProviders: ['unconfigured'], hasJev: false, readOnly: false, loading: false,
    t: (key: keyof typeof en) => en[key], onSaved: vi.fn(async () => {}),
    api: { settings: { mutate: vi.fn(async () => ok(namespace)), describe: vi.fn() } } as never }
}

it('offers session and exact conversation routes while excluding media and unavailable providers', () => {
  render(<DecisionModel {...owner()} />)
  const select = screen.getByRole<HTMLSelectElement>('combobox', { name: en.decisionModel })
  expect([...select.options].map(option => option.value)).toEqual([
    'off', 'session', '["first","same"]', '["first","unnamed"]', '["second","same"]', '["second","unnamed"]',
    '["jev","same"]', '["jev","unnamed"]',
  ])
  expect(screen.queryByRole('option', { name: 'Jev' })).toBeNull()
  expect(screen.getAllByRole('option', { name: 'unnamed' })).toHaveLength(3)
})

it.each([
  ['session', '', ''], ['jev', 'jev', ''], ['["second","same"]', 'second', 'same'], ['["jev","same"]', 'jev', 'same'],
])('saves %s atomically and waits for the Host acknowledgement', async (key, provider, model) => {
  const props = owner()
  const pending = Promise.withResolvers<unknown>()
  const mutate = vi.fn(() => pending.promise)
  render(<DecisionModel {...props} hasJev api={{ settings: { mutate } } as never} />)
  fireEvent.change(screen.getByRole('combobox'), { target: { value: key } })
  expect(screen.getByRole('status').textContent).toBe(en.saving)
  expect(props.onSaved).not.toHaveBeenCalled()
  expect(mutate).toHaveBeenCalledExactlyOnceWith({ ns: 'browser-decisions', expectedRevision: 7, ops: [
    { op: 'set', path: ['enabled'], value: true }, { op: 'set', path: ['provider'], value: provider },
    { op: 'set', path: ['model'], value: model },
  ] })
  const acknowledged = { ...props.namespace, revision: 8, value: { enabled: true, provider, model } }
  pending.resolve(ok(acknowledged))
  await screen.findByText(en.decisionSaved)
  expect(props.onSaved).toHaveBeenCalledWith(acknowledged)
})

it('turns decisions off without deleting the chosen route', async () => {
  const props = owner({ enabled: true, provider: 'second', model: 'same' })
  const mutate = vi.fn(async () => ok(props.namespace))
  render(<DecisionModel {...props} api={{ settings: { mutate } } as never} />)
  fireEvent.change(screen.getByRole('combobox'), { target: { value: 'off' } })
  await screen.findByText(en.decisionSaved)
  expect(mutate).toHaveBeenCalledWith({ ns: 'browser-decisions', expectedRevision: 7,
    ops: [{ op: 'set', path: ['enabled'], value: false }] })
})

it.each([['missing', 'gone'], ['jev', '']])('retains an unavailable saved route %s/%s without selecting a substitute', (provider, model) => {
  render(<DecisionModel {...owner({ enabled: true, provider, model })} />)
  const select = screen.getByRole<HTMLSelectElement>('combobox')
  expect(select.selectedOptions[0]!.disabled).toBe(true)
  expect(select.selectedOptions[0]!.textContent).toContain(provider === 'jev' ? 'Jev' : `${provider} / ${model}`)
})

it('shows the session route for an enabled preference without a pinned provider or model', () => {
  const props = owner()
  render(<DecisionModel {...props} namespace={{ ...props.namespace, value: { enabled: true } }} />)
  expect(screen.getByRole<HTMLSelectElement>('combobox').value).toBe('session')
})

it.each([
  ['settings-invalid', undefined, 'Invalid selection'],
  ['settings-conflict', ok({ namespaces: [] }), 'Revision conflict'],
  ['settings-conflict', { result: { ok: false, error: { message: 'Could not reload' } } }, 'Could not reload'],
] as const)('keeps the draft after a failed write or refresh displaying %s %j', async (code, response, message) => {
  const props = owner()
  const mutate = vi.fn(async () => ({ result: { ok: false, error: {
    code, message: code === 'settings-conflict' ? 'Revision conflict' : 'Invalid selection',
  } } }))
  const describe = vi.fn(async () => response)
  render(<DecisionModel {...props} api={{ settings: { mutate, describe } } as never} />)
  fireEvent.change(screen.getByRole('combobox'), { target: { value: 'session' } })
  await waitFor(() => { expect(screen.getByRole('alert').textContent).toBe(message) })
  expect(describe).toHaveBeenCalledTimes(code === 'settings-conflict' ? 1 : 0)
  expect(screen.getByRole<HTMLSelectElement>('combobox').value).toBe('session')
  expect(props.onSaved).not.toHaveBeenCalled()
})

it('refreshes a conflicting revision and keeps the draft available for retry or discard', async () => {
  const props = owner()
  const updated = { ...props.namespace, revision: 8 }
  const mutate = vi.fn().mockResolvedValueOnce({ result: { ok: false, error: { code: 'settings-conflict', message: 'Revision conflict' } } })
    .mockResolvedValueOnce(ok(updated))
  const describe = vi.fn(async () => ok({ namespaces: [updated] }))
  const view = render(<DecisionModel {...props} api={{ settings: { mutate, describe } } as never} />)
  fireEvent.change(screen.getByRole('combobox'), { target: { value: 'session' } })
  await waitFor(() => { expect(props.onSaved).toHaveBeenCalledWith(updated) })
  expect(screen.queryByText(en.decisionSaved)).toBeNull()
  expect(screen.getByRole<HTMLSelectElement>('combobox').value).toBe('session')
  view.rerender(<DecisionModel {...props} namespace={updated} api={{ settings: { mutate, describe } } as never} />)
  fireEvent.click(screen.getByRole('button', { name: en.retry }))
  await screen.findByText(en.decisionSaved)
  expect(mutate.mock.calls[1]![0]).toMatchObject({ expectedRevision: 8 })
})

it('retains failed writes and discards them without changing the saved choice', async () => {
  const props = owner()
  const mutate = vi.fn(async () => { throw new Error('Disconnected') })
  render(<DecisionModel {...props} api={{ settings: { mutate } } as never} />)
  fireEvent.change(screen.getByRole('combobox'), { target: { value: 'session' } })
  expect((await screen.findByRole('alert')).textContent).toBe('Disconnected')
  expect(screen.queryByText(en.decisionSaved)).toBeNull()
  fireEvent.click(screen.getByRole('button', { name: en.discard }))
  expect(screen.getByRole<HTMLSelectElement>('combobox').value).toBe('off')
  expect(screen.queryByRole('alert')).toBeNull()
})

it('preserves a failed draft identity when its provider becomes unavailable', async () => {
  const props = owner({ enabled: true, provider: 'first', model: 'same' })
  const mutate = vi.fn(async () => { throw new Error('Disconnected') })
  const api = { settings: { mutate } } as never
  const view = render(<DecisionModel {...props} api={api} />)
  fireEvent.change(screen.getByRole('combobox'), { target: { value: '["second","same"]' } })
  await screen.findByRole('alert')
  view.rerender(<DecisionModel {...props} api={api} unavailableProviders={['second']} />)
  const select = screen.getByRole<HTMLSelectElement>('combobox')
  expect(select.value).toBe('["second","same"]')
  expect(select.selectedOptions[0]!.textContent).toContain('second / same')
  expect(screen.getByText('second / same')).toBeTruthy()
  expect(screen.getByRole<HTMLButtonElement>('button', { name: en.retry }).disabled).toBe(true)
  fireEvent.click(screen.getByRole('button', { name: en.discard }))
  expect(select.value).toBe('["first","same"]')
})

it.each([{ readOnly: true }, { loading: true }])('disables writes when unavailable %j', (state) => {
  const props = owner()
  const mutate = vi.fn()
  render(<DecisionModel {...props} {...state} api={{ settings: { mutate } } as never} />)
  expect(screen.getByRole<HTMLSelectElement>('combobox').disabled).toBe(true)
  fireEvent.change(screen.getByRole('combobox'), { target: { value: 'session' } })
  expect(mutate).not.toHaveBeenCalled()
})
