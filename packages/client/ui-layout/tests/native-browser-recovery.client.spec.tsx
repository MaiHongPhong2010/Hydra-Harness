// @vitest-environment jsdom
import { createRef } from 'react'
import { afterEach, expect, it, vi } from 'vitest'
import { act, cleanup, fireEvent, render, waitFor } from '@testing-library/react'
import { NativeBrowserPane, type NativeBrowserApi } from '../src/client/NativeBrowserPane.tsx'

type Profiles = Awaited<ReturnType<NonNullable<NativeBrowserApi['agentProfiles']>>>

const saved: Profiles = {
  profiles: [
    { id: 'opaque-first-login', modifiedAt: Date.UTC(2026, 11, 9), selected: false, claimed: false },
    { id: 'opaque-busy-login', selected: false, claimed: true },
    { id: 'opaque-current-login', selected: true, claimed: true },
  ],
  selected: 'opaque-current-login',
}

function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((done) => { resolve = done })
  return { promise, resolve }
}

function bridge() {
  const request = vi.fn<NativeBrowserApi['request']>(async () => ({ active: null, tabs: [] }))
  const agentProfiles = vi.fn(async (): Promise<Profiles> => saved)
  const selectAgentProfile = vi.fn(async (_profile: string | null): Promise<Profiles> => saved)
  const api: NativeBrowserApi = {
    basicNavigation: true, request, agentProfiles, selectAgentProfile,
    openLink: async () => false, setControlsFocus: async () => {}, setBounds: () => {},
  }
  return { api, request, agentProfiles, selectAgentProfile }
}

function pane(api: NativeBrowserApi) {
  return render(<NativeBrowserPane api={api} active viewport={createRef<HTMLDivElement>()} onEmpty={() => {}} />)
}

function control<T extends HTMLElement>(element: HTMLElement, constructor: { new(): T }): T {
  if (!(element instanceof constructor)) throw new TypeError('Expected a native form control')
  return element
}

afterEach(() => { cleanup(); vi.restoreAllMocks() })

it('loads saved logins only on request and hides recovery after an empty inventory', async () => {
  const fixture = bridge()
  fixture.agentProfiles.mockResolvedValue({ profiles: [], selected: null })
  const view = pane(fixture.api)
  expect(fixture.agentProfiles).not.toHaveBeenCalled()
  fireEvent.click(view.getByRole('button', { name: 'Restore Agent login' }))
  await waitFor(() => { expect(view.queryByRole('button', { name: 'Restore Agent login' })).toBeNull() })
  expect(view.queryByRole('combobox')).toBeNull()
  expect(fixture.selectAgentProfile).not.toHaveBeenCalled()
})

it('omits recovery when the native bridge does not expose both operations', () => {
  const { api } = bridge()
  delete api.agentProfiles
  const view = pane(api)
  expect(view.queryByRole('button', { name: 'Restore Agent login' })).toBeNull()
})

it('labels saved logins without internal ids and applies a draft only after acknowledgement', async () => {
  const fixture = bridge()
  const accepted = deferred<Profiles>()
  fixture.selectAgentProfile.mockReturnValue(accepted.promise)
  const view = pane(fixture.api)
  fireEvent.click(view.getByRole('button', { name: 'Restore Agent login' }))
  const select = await view.findByRole('combobox', { name: 'Agent login' })
  expect(view.getByText('Choose a saved Agent login. Applying closes the Agent tabs for this chat.')).toBeTruthy()
  expect(view.container.textContent).not.toContain('opaque-')
  expect(control(view.getByRole('option', { name: /Saved login 2.*In use by another chat/ }), HTMLOptionElement).disabled).toBe(true)
  expect(control(view.getByRole('option', { name: 'Saved login 3' }), HTMLOptionElement).disabled).toBe(false)
  fireEvent.change(select, { target: { value: 'opaque-first-login' } })
  expect(fixture.selectAgentProfile).not.toHaveBeenCalled()
  fireEvent.click(view.getByRole('button', { name: 'Apply' }))
  expect(fixture.selectAgentProfile).toHaveBeenCalledExactlyOnceWith('opaque-first-login')
  expect(control(view.getByRole('combobox'), HTMLSelectElement).disabled).toBe(true)
  expect(control(view.getByRole('button', { name: 'Apply' }), HTMLButtonElement).disabled).toBe(true)
  expect(view.getByRole('status').textContent).toBe('Applying login…')
  await act(async () => { accepted.resolve({ ...saved, selected: 'opaque-first-login' }) })
  await waitFor(() => { expect(control(view.getByRole('combobox'), HTMLSelectElement).disabled).toBe(false) })
  expect(fixture.request).toHaveBeenLastCalledWith({ kind: 'state' })
  expect(control(view.getByRole('combobox'), HTMLSelectElement).value).toBe('opaque-first-login')
})

it('keeps a failed draft available for retry and supports the current chat profile explicitly', async () => {
  const fixture = bridge()
  fixture.selectAgentProfile.mockRejectedValueOnce(new Error('The saved login is in use.'))
  fixture.selectAgentProfile.mockResolvedValueOnce({ ...saved, selected: 'opaque-first-login' })
  fixture.selectAgentProfile.mockResolvedValueOnce({ ...saved, selected: null })
  const view = pane(fixture.api)
  fireEvent.click(view.getByRole('button', { name: 'Restore Agent login' }))
  const select = await view.findByRole('combobox', { name: 'Agent login' })
  fireEvent.change(select, { target: { value: 'opaque-first-login' } })
  fireEvent.click(view.getByRole('button', { name: 'Apply' }))
  expect((await view.findByRole('alert')).textContent).toContain('The saved login is in use.')
  expect(control(view.getByRole('combobox'), HTMLSelectElement).value).toBe('opaque-first-login')
  fireEvent.click(view.getByRole('button', { name: 'Apply' }))
  await waitFor(() => { expect(view.queryByRole('alert')).toBeNull() })
  fireEvent.change(select, { target: { value: '' } })
  fireEvent.click(view.getByRole('button', { name: 'Apply' }))
  await waitFor(() => { expect(fixture.selectAgentProfile).toHaveBeenLastCalledWith(null) })
})

it('rejects claimed drafts and discards a recovery reply after the current chat changes', async () => {
  const fixture = bridge()
  const old = deferred<Profiles>()
  fixture.agentProfiles.mockReturnValueOnce(old.promise)
  fixture.agentProfiles.mockResolvedValueOnce({ profiles: [{ id: 'new-chat-login', selected: false, claimed: false }], selected: null })
  const view = pane(fixture.api)
  fireEvent.click(view.getByRole('button', { name: 'Restore Agent login' }))
  act(() => { window.dispatchEvent(new Event('hydra:browser-agent-session-changed')) })
  fireEvent.click(view.getByRole('button', { name: 'Restore Agent login' }))
  await view.findByRole('combobox', { name: 'Agent login' })
  await act(async () => { old.resolve(saved) })
  expect(view.getAllByRole('option')).toHaveLength(2)
  expect(control(view.getByRole('combobox'), HTMLSelectElement).value).toBe('')
  expect(fixture.selectAgentProfile).not.toHaveBeenCalled()
  fireEvent.click(view.getByRole('button', { name: 'Cancel' }))
  expect(view.queryByRole('combobox')).toBeNull()
  fixture.agentProfiles.mockResolvedValueOnce(saved)
  fireEvent.click(view.getByRole('button', { name: 'Restore Agent login' }))
  const select = await view.findByRole('combobox', { name: 'Agent login' })
  fireEvent.change(select, { target: { value: 'opaque-busy-login' } })
  expect(control(view.getByRole('button', { name: 'Apply' }), HTMLButtonElement).disabled).toBe(true)
  fireEvent.submit(view.getByRole('form', { name: 'Restore Agent login' }))
  expect(fixture.selectAgentProfile).not.toHaveBeenCalled()
})

it('uses vector page icons for tabs and bookmarks when the Host supplies raster favicons', async () => {
  const fixture = bridge()
  const favicon = 'data:image/png;base64,aW5jb21wbGV0ZQ=='
  fixture.request.mockResolvedValue({
    active: 1,
    tabs: [{ id: 1, title: 'Example', url: 'https://example.test/', favicon,
      loading: false, loadFailed: false, zoomPercent: 100, muted: false,
      playingAudio: false, canGoBack: false, canGoForward: false, document: 1, find: null }],
  })
  const api: NativeBrowserApi = {
    ...fixture.api, basicNavigation: false,
    bookmarks: async () => [{ id: 'bookmark', title: 'Saved page', url: 'https://saved.test/', favicon }],
    removeBookmark: async () => {}, pickDownloadDirectory: async () => null,
    downloads: async () => [], openDownload: async () => {}, removeDownload: async () => {}, clearDownloads: async () => {},
    visits: async () => [], openVisit: async () => {}, removeVisit: async () => {}, clearVisits: async () => {}, clearData: async () => {},
  }
  const view = pane(api)
  const tab = await view.findByRole('button', { name: 'Example' })
  const bookmark = await view.findByRole('button', { name: 'Saved page' })
  expect(tab.querySelector('svg')).not.toBeNull()
  expect(bookmark.querySelector('svg')).not.toBeNull()
  expect(view.container.querySelector('img')).toBeNull()
})
