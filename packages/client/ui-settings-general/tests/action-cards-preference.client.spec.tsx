// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { bindSnapshotSelector, makeTranslate } from '@hydraharness/harness-client-test-runtime'
import { createSnapshotStore, type SettingsScopeSnapshot } from '@hydraharness/harness-client-runtime/client'
import { ActionCardsPreference, type ActionCardsSettings } from '../src/client/ActionCardsPreference.tsx'
import { en } from '../src/client/locales.ts'

afterEach(cleanup)

function bench(status: SettingsScopeSnapshot<ActionCardsSettings>['status'] = 'ready', writable = true) {
  const store = createSnapshotStore<SettingsScopeSnapshot<ActionCardsSettings>>({
    status, value: { enabled: true }, base: { enabled: true }, user: {}, revision: 0, writable, mode: 'host',
  })
  const save = vi.fn<(value: string | boolean) => Promise<void>>().mockResolvedValue(undefined)
  render(<ActionCardsPreference useRecommendations={bindSnapshotSelector(store)} save={save} t={makeTranslate(en)}
    useSessions={(() => {}) as never} useWorkspaces={(() => {}) as never} useResource={(() => {}) as never} />)
  return { store, save }
}

describe('personalized recommendations preference', () => {
  it('shows accepted state and waits for the Host acknowledgement before changing it', async () => {
    const b = bench()
    const pending = Promise.withResolvers<undefined>()
    b.save.mockReturnValueOnce(pending.promise)
    const toggle = screen.getByRole('switch', { name: 'Personalized recommendations' })
    expect(toggle.getAttribute('aria-checked')).toBe('true')
    fireEvent.click(toggle)
    expect(b.save).toHaveBeenCalledExactlyOnceWith(false)
    expect(toggle).toHaveProperty('disabled', true)
    expect(screen.getByRole('status').textContent).toBe('Saving…')
    act(() => { b.store.update((state) => { state.value = { enabled: false } }); pending.resolve(undefined) })
    await waitFor(() => { expect(toggle).toHaveProperty('disabled', false) })
    expect(toggle.getAttribute('aria-checked')).toBe('false')
    expect(screen.getByRole('status').textContent).toBe('Saved')
  })

  it('retains the accepted value and allows retry after a refused write', async () => {
    const b = bench()
    b.save.mockRejectedValueOnce(new Error('Host refused'))
    const toggle = screen.getByRole('switch', { name: 'Personalized recommendations' })
    fireEvent.click(toggle)
    expect(await screen.findByRole('alert')).toHaveProperty('textContent', 'Host refused')
    expect(toggle.getAttribute('aria-checked')).toBe('true')
    await waitFor(() => { expect(toggle).toHaveProperty('disabled', false) })
    fireEvent.click(toggle)
    await waitFor(() => { expect(b.save).toHaveBeenCalledTimes(2) })
  })

  it('hides unavailable configuration and disables read-only settings', () => {
    const b = bench('unavailable')
    expect(screen.queryByRole('switch')).toBeNull()
    act(() => { b.store.update((state) => { state.status = 'ready'; state.writable = false }) })
    expect(screen.getByRole('switch', { name: 'Personalized recommendations' })).toHaveProperty('disabled', true)
  })
})
