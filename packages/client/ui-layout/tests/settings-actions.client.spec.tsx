// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { bindSnapshotSelector, makeTranslate, stubSettingsScope } from '@hydraharness/harness-client-test-runtime'
import type { DesktopPreferences } from '../src/preferences.ts'
import { DesktopPreferenceRow } from '../src/client/DesktopPreferenceRow.tsx'
import { LicensesRow } from '../src/client/LicensesRow.tsx'
import { en } from '../src/client/desktop-locales.ts'

afterEach(cleanup)

const unused = (): never => { throw new Error('Unexpected runtime call') }
const kit = { useSessions: unused, useWorkspaces: unused, useResource: unused, t: makeTranslate(en) }

it('shows only the startup status reported by the OS and surfaces failures opening its settings', async () => {
  const openStartup = vi.fn<() => Promise<void>>().mockRejectedValueOnce(new Error('Startup unavailable'))
  const preferences = bindSnapshotSelector(stubSettingsScope<DesktopPreferences>().scope)
  const row = (startup: { available: boolean; enabled?: boolean }) => (
    <DesktopPreferenceRow {...kit} field="startup" title="startup.title" description="startup.description"
      applies="applied" save={unused} openStartup={openStartup} usePreferences={preferences}
      useNative={select => select({ status: { startup, shells: [], notifications: false, preferences: {} } })} />
  )
  const view = render(row({ available: false }))
  expect(screen.queryByText('Launch at login')).toBeNull()
  view.rerender(row({ available: true }))
  expect(screen.queryByText(/^(On|Off)$/)).toBeNull()
  view.rerender(row({ available: true, enabled: true }))
  expect(screen.getByText('On')).toBeTruthy()
  view.rerender(row({ available: true, enabled: false }))
  expect(screen.getByText('Off')).toBeTruthy()
  const button = screen.getByRole<HTMLButtonElement>('button', { name: 'Open Startup Apps' })
  fireEvent.click(button)
  expect(button.disabled).toBe(true)
  expect((await screen.findByRole('alert')).textContent).toBe('Startup unavailable')
  expect(button.disabled).toBe(false)
  expect(screen.getByText('Off')).toBeTruthy()
})

it('pairs package links with licenses and keeps the vendored notice in the dialog', () => {
  render(<LicensesRow {...kit} />)
  const view = screen.getByRole('button', { name: 'View' })
  expect(screen.queryByRole('dialog')).toBeNull()
  view.focus()
  fireEvent.click(view)

  const dialog = within(screen.getByRole('dialog', { name: 'Open source licenses' }))
  const table = within(dialog.getByRole('table'))
  expect(table.getAllByRole('columnheader').map(cell => cell.textContent)).toEqual(['Package', 'License'])
  const row = within(table.getByRole('row', { name: '@opentelemetry/api Apache-2.0' }))
  const link = row.getByRole('link', { name: '@opentelemetry/api' })
  expect(link.getAttribute('href')).toBe('https://github.com/open-telemetry/opentelemetry-js')
  expect(link.getAttribute('rel')).toBe('noopener noreferrer')
  expect(dialog.getByText('Vendored Cordis libraries: MIT.')).toBeTruthy()

  fireEvent.click(dialog.getByRole('button', { name: 'Close' }))
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(document.activeElement).toBe(view)
})
