// @vitest-environment jsdom
/** Scalar preferences retain accepted values while their owner acknowledges a save. */
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { PreferenceRow } from '../src/PreferenceRow.tsx'

afterEach(cleanup)
const copy = { title: 'Preference', description: 'Accepted value', savingLabel: 'Saving', appliesLabel: 'Applied' }

it.each([new Error('Save refused'), 'Save refused'])('retains a switch value after rejection and permits retry: %s', async (failure) => {
  const change = vi.fn<(value: string | boolean) => Promise<void>>()
    .mockRejectedValueOnce(failure).mockResolvedValueOnce(undefined)
  const view = render(<PreferenceRow {...copy} value={false} onChange={change} details={<span>Policy details</span>}>
    <span>Related control</span>
  </PreferenceRow>)
  const control = screen.getByRole('switch', { name: 'Preference' })
  expect(screen.getByText('Policy details')).toBeDefined()
  expect(screen.getByText('Related control')).toBeDefined()
  fireEvent.click(control)
  expect(screen.getByRole('status').textContent).toBe('Saving')
  expect((await screen.findByRole('alert')).textContent).toBe('Save refused')
  expect(control.getAttribute('aria-checked')).toBe('false')
  fireEvent.click(control)
  await waitFor(() => { expect(screen.getByRole('status').textContent).toBe('Applied') })
  expect(change.mock.calls).toEqual([[true], [true]])
  view.rerender(<PreferenceRow {...copy} value onChange={change} />)
  expect(control.getAttribute('aria-checked')).toBe('true')
})

it('shows an unavailable choice and follows the next accepted selection', async () => {
  const change = vi.fn(async (_value: string | boolean) => {})
  const options = [{ value: 'one', label: 'One' }, { value: 'two', label: 'Two', disabled: true }]
  const view = render(<PreferenceRow {...copy} value="unavailable" options={options} onChange={change} />)
  const select = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Preference' })
  expect(screen.getByRole<HTMLOptionElement>('option', { name: 'unavailable' }).disabled).toBe(true)
  expect(screen.getByRole<HTMLOptionElement>('option', { name: 'Two' }).disabled).toBe(true)
  fireEvent.change(select, { target: { value: 'one' } })
  await waitFor(() => { expect(screen.getByRole('status').textContent).toBe('Applied') })
  expect(change).toHaveBeenCalledExactlyOnceWith('one')
  expect(select.value).toBe('unavailable')
  view.rerender(<PreferenceRow {...copy} value="one" options={options} onChange={change} />)
  expect(select.value).toBe('one')
  expect(screen.queryByRole('option', { name: 'unavailable' })).toBeNull()
})

it('saves a changed text draft on blur once and respects pending and disabled ownership', async () => {
  const pending = Promise.withResolvers<undefined>()
  const change = vi.fn((_value: string | boolean) => pending.promise)
  const view = render(<PreferenceRow {...copy} value="stored" onChange={change} />)
  const input = screen.getByRole<HTMLInputElement>('textbox', { name: 'Preference' })
  fireEvent.blur(input)
  expect(change).not.toHaveBeenCalled()
  fireEvent.change(input, { target: { value: 'draft' } })
  act(() => { fireEvent.blur(input); fireEvent.blur(input) })
  expect(change).toHaveBeenCalledExactlyOnceWith('draft')
  expect(input.disabled).toBe(true)
  await act(async () => { pending.resolve(undefined); await pending.promise })
  expect(screen.getByRole('status').textContent).toBe('Applied')
  view.rerender(<PreferenceRow {...copy} value="accepted" onChange={change} />)
  expect(input.value).toBe('accepted')
  fireEvent.blur(input)
  expect(change).toHaveBeenCalledOnce()
  fireEvent.change(input, { target: { value: 'not admitted' } })
  view.rerender(<PreferenceRow {...copy} value="accepted" onChange={change} disabled />)
  fireEvent.blur(input)
  expect(change).toHaveBeenCalledOnce()
})
