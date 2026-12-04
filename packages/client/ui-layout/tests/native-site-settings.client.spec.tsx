// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { makeTranslate } from '@hydraharness/harness-client-test-runtime'
import { NativeSiteSettings, type NativeSiteSettingsApi } from '../src/client/NativeSiteSettings.tsx'
import { en } from '../src/client/browser-locales.ts'

afterEach(cleanup)

it('keeps a rejected draft and refreshes canonical site rows after an accepted save', async () => {
  const list = vi.fn<NativeSiteSettingsApi['list']>(async () => [])
  const save = vi.fn<NativeSiteSettingsApi['save']>(async () => { throw new Error('Invalid site') })
  const remove = vi.fn<NativeSiteSettingsApi['remove']>(async () => {})
  const api: NativeSiteSettingsApi = {
    list,
    save,
    remove,
  }
  render(<NativeSiteSettings api={api} disabled={false} t={makeTranslate(en)} />)
  fireEvent.click(screen.getByRole('button', { name: '+ Add' }))
  const dialog = screen.getByRole('dialog', { name: 'Add site permission' })
  fireEvent.change(within(dialog).getByRole('textbox'), { target: { value: 'https://EXAMPLE.test/path' } })
  expect(within(dialog).getByRole('combobox', { name: 'Camera and microphone' }).getAttribute('disabled')).not.toBeNull()
  fireEvent.click(within(dialog).getByRole('button', { name: 'Save' }))
  await waitFor(() => { expect(within(dialog).getByRole('alert').textContent).toContain('Invalid site') })
  expect(within(dialog).getByRole<HTMLInputElement>('textbox').value).toBe('https://EXAMPLE.test/path')
  save.mockResolvedValueOnce()
  list.mockResolvedValueOnce([{ origin: 'https://example.test', access: 'block', media: 'block' }])
  fireEvent.click(within(dialog).getByRole('button', { name: 'Save' }))
  await waitFor(() => { expect(screen.queryByRole('dialog', { name: 'Add site permission' })).toBeNull() })
  expect(screen.getByText('https://example.test')).toBeTruthy()
  fireEvent.click(screen.getByRole('button', { name: 'Remove https://example.test' }))
  await waitFor(() => { expect(remove).toHaveBeenCalledWith('https://example.test') })
})

it('makes site writes unavailable while Settings is read only', async () => {
  const save = vi.fn<NativeSiteSettingsApi['save']>(async () => {})
  const api: NativeSiteSettingsApi = {
    list: vi.fn(async () => []),
    save,
    remove: vi.fn(async () => {}),
  }
  render(<NativeSiteSettings api={api} disabled t={makeTranslate(en)} />)
  expect(screen.getByRole<HTMLButtonElement>('button', { name: '+ Add' }).disabled).toBe(true)
  expect(save).not.toHaveBeenCalled()
})
