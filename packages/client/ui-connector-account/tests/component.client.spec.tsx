// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, within, waitFor } from '@testing-library/react'
import { AccountsTab, type AccountsTabProps } from '../src/client/AccountsTab.tsx'
import { en } from '../src/client/locales.ts'
import type { AccountState, AccountView } from '../src/client/types.ts'

afterEach(cleanup)

const account: AccountView = {
  id: 'vendor', packageName: '@acme/vendor', title: 'Vendor account', hint: 'The account held by Vendor CLI.', state: 'disconnected',
  operations: [{ id: 'check', label: 'Check' }, { id: 'connect', label: 'Connect' }, { id: 'disconnect', label: 'Disconnect' }],
}

function mount(accountView = account, owned = false) {
  const state: AccountState = { accounts: [accountView], pending: [], authorizationIds: owned ? ['run-1'] : [], error: false }
  const start = vi.fn(async () => {})
  const cancel = vi.fn(async () => {})
  const refresh = vi.fn(async () => {})
  const setVisible = vi.fn()
  const props = {
    active: true, query: '', useAccounts: (select: (snapshot: AccountState) => unknown) => select(state),
    start, cancel, refresh, setVisible, t: (key: keyof typeof en) => en[key],
  } as unknown as AccountsTabProps
  return { ...render(<AccountsTab {...props} />), props, state, start, cancel, refresh, setVisible }
}

describe('connector account tab', () => {
  it.each([['timed-out', 'timeout'], ['output-limit', 'outputLimit']] as const)('shows the actionable %s failure outcome', (code, key) => {
    mount({ ...account, lastOutcome: { operation: 'check', status: 'failed', error: { code } } })
    expect(screen.getByRole('alert').textContent).toBe(en[key])
  })

  it('refreshes an errored roster and dismisses a pending disconnect from its close control', () => {
    const bench = mount()
    bench.state.error = true
    bench.rerender(<AccountsTab {...bench.props} />)
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }))
    expect(bench.refresh).toHaveBeenCalledOnce()
    expect(screen.getByRole('alert').textContent).toBe(en.error)
    fireEvent.click(screen.getByRole('button', { name: 'Disconnect' }))
    fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Close' }))
    expect(screen.queryByRole('dialog')).toBeNull()
    expect(bench.start).not.toHaveBeenCalled()
    bench.state.pending = ['vendor']
    bench.rerender(<AccountsTab {...bench.props} />)
    expect(screen.getByRole('button', { name: 'Connect' })).toHaveProperty('disabled', true)
  })

  it('ignores a stale authorization link and cancellation button after the operation disappears', () => {
    const view: AccountView = { ...account, active: { id: 'run-1', operation: 'connect', phase: 'running', cancellable: true, authorizationUrl: 'https://vendor.test/login' } }
    const bench = mount(view, true)
    const openExternal = vi.fn(async () => {})
    bench.rerender(<AccountsTab {...bench.props} openExternal={openExternal} />)
    const link = screen.getByRole('link')
    link.addEventListener('click', (event) => { event.preventDefault() })
    const cancel = screen.getByRole('button', { name: 'Cancel' })
    delete view.active
    fireEvent.click(link)
    fireEvent.click(cancel)
    expect(openExternal).not.toHaveBeenCalled()
    expect(bench.cancel).not.toHaveBeenCalled()
  })

  it('does not publish an external-browser failure after the tab unloads', async () => {
    const bench = mount({ ...account, active: { id: 'run-1', operation: 'connect', phase: 'running', cancellable: true, authorizationUrl: 'https://vendor.test/login' } }, true)
    let fail!: (reason: Error) => void
    const openExternal = vi.fn(() => new Promise<void>((_resolve, reject) => { fail = reject }))
    bench.rerender(<AccountsTab {...bench.props} openExternal={openExternal} />)
    fireEvent.click(screen.getByRole('link'))
    expect(openExternal).toHaveBeenCalledOnce()
    bench.unmount()
    fail(new Error('browser unavailable'))
    await Promise.resolve()
    expect(screen.queryByRole('alert')).toBeNull()
  })
  it.each([
    ['scope', 'scopeRequired', 'Grant additional access'],
    ['rejected', 'authorizationRejected', 'Reconnect'],
    ['expired', 'authorizationExpired', 'Reconnect'],
    ['binding', 'authorizationBindingChanged', 'Reconnect'],
  ] as const)('shows %s renewal guidance and replaces the previous success with the advertised action', (reauthorizationReason, detailKey, label) => {
    const bench = mount({ ...account, id: 'mcp:linear', reauthorizationReason,
      operations: [{ id: 'connect', label }], lastOutcome: { operation: 'connect', status: 'succeeded' } })
    expect(screen.getByRole('status').textContent).toBe('Reconnect required')
    expect(screen.getByText(en[detailKey])).toBeTruthy()
    expect(screen.queryByText('Operation completed.')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: label }))
    expect(bench.start).toHaveBeenCalledWith('mcp:linear', 'connect')
    bench.state.accounts = [{ ...account, id: 'mcp:linear', state: 'connected', lastOutcome: { operation: 'connect', status: 'succeeded' } }]
    bench.rerender(<AccountsTab {...bench.props} />)
    expect(screen.queryByText('Reconnect required')).toBeNull()
    expect(screen.queryByText(en[detailKey])).toBeNull()
    expect(screen.getByText('Operation completed.')).toBeTruthy()
  })

  it.each(['failed', 'cancelled'] as const)('retains a %s attempt while renewed MCP consent is required', (status) => {
    mount({ ...account, id: 'mcp:notion', reauthorizationReason: 'scope', lastOutcome: {
      operation: 'connect', status, ...(status === 'failed' ? { error: { code: 'private-provider-error' } } : {}),
    } })
    expect(screen.getByText('Reconnect required')).toBeTruthy()
    expect(screen.getByText(status === 'failed' ? 'The operation failed. Try again.' : 'Operation cancelled.')).toBeTruthy()
    expect(document.body.textContent).not.toContain('private-provider-error')
  })

  it('keeps the renewal attempt stage and cancellation controls visible', () => {
    const bench = mount({ ...account, id: 'mcp:notion', reauthorizationReason: 'scope',
      active: { id: 'run-1', operation: 'connect', phase: 'running', stage: 'authorizing', cancellable: true } })
    expect(screen.getByRole('status').textContent).toBe('Waiting for authorization…')
    expect(screen.getByText(en.scopeRequired)).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(bench.cancel).toHaveBeenCalledWith('mcp:notion', 'run-1')
    bench.state.accounts[0]!.active!.phase = 'cancelling'
    bench.rerender(<AccountsTab {...bench.props} />)
    expect(screen.getByRole('status').textContent).toBe('Cancelling…')
  })

  it('shows owner and acknowledged account state, filters shared search and follows selection', () => {
    const bench = mount()
    expect(screen.getByRole('region', { name: 'Vendor account' })).toBeTruthy()
    expect(screen.getByText('@acme/vendor')).toBeTruthy()
    expect(screen.getByRole('status').textContent).toBe('Not connected')
    expect(bench.setVisible).toHaveBeenCalledWith(true)
    fireEvent.click(screen.getByRole('button', { name: 'Check' }))
    expect(bench.start).toHaveBeenCalledWith('vendor', 'check')
    bench.rerender(<AccountsTab {...bench.props} active={false} query="missing" />)
    expect(bench.setVisible).toHaveBeenCalledWith(false)
    expect(screen.getByText('No connector accounts match this search.')).toBeTruthy()
    bench.unmount()
  })

  it('requires confirmation before requesting disconnect', () => {
    const bench = mount({ ...account, state: 'connected' })
    fireEvent.click(screen.getByRole('button', { name: 'Disconnect' }))
    expect(bench.start).not.toHaveBeenCalled()
    const dialog = screen.getByRole('dialog', { name: 'Disconnect Vendor account?' })
    fireEvent.click(within(dialog).getByRole('button', { name: 'Disconnect' }))
    expect(bench.start).toHaveBeenCalledWith('vendor', 'disconnect')
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('uses advertised MCP actions and confirms sign-out with generic connector copy', () => {
    const bench = mount({ ...account, id: 'mcp:work_docs', title: 'work_docs', packageName: 'mcp:work_docs', state: 'signed-out',
      operations: [{ id: 'connect', label: 'Connect' }, { id: 'reconnect', label: 'Reconnect' }, { id: 'retry', label: 'Retry' },
        { id: 'sign-out', label: 'Sign out', confirmation: 'sign-out' }] })
    expect(screen.getByRole('status').textContent).toBe('Signed out')
    for (const [label, operation] of [['Connect', 'connect'], ['Reconnect', 'reconnect'], ['Retry', 'retry']] as const) {
      fireEvent.click(screen.getByRole('button', { name: label }))
      expect(bench.start).toHaveBeenLastCalledWith('mcp:work_docs', operation)
    }
    bench.start.mockClear()
    fireEvent.click(screen.getByRole('button', { name: 'Sign out' }))
    expect(bench.start).not.toHaveBeenCalled()
    const dialog = screen.getByRole('dialog', { name: 'Sign out of work_docs?' })
    expect(within(dialog).getByText('This connector will sign out of the account.')).toBeTruthy()
    fireEvent.click(within(dialog).getByRole('button', { name: 'Sign out' }))
    expect(bench.start).toHaveBeenCalledWith('mcp:work_docs', 'sign-out', true)
  })

  it('hands an MCP offer to the desktop bridge only on click and hides bridge error details', async () => {
    const bench = mount({ ...account, id: 'mcp:work_docs', active: {
      id: 'run-1', operation: 'connect', phase: 'running', stage: 'authorizing', cancellable: true,
      authorizationUrl: 'http://127.0.0.1:43123/authorize?state=one',
    } }, true)
    const openExternal = vi.fn(async () => { throw new Error('private-authorization-details') })
    bench.rerender(<AccountsTab {...bench.props} openExternal={openExternal} />)
    expect(openExternal).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole('link', { name: 'Continue sign-in' }))
    expect(openExternal).toHaveBeenCalledWith('http://127.0.0.1:43123/authorize?state=one')
    await waitFor(() => { expect(screen.getByRole('alert').textContent).toBe('Could not open the system browser. Try the sign-in link again.') })
    expect(document.body.textContent).not.toContain('private-authorization-details')
    bench.state.accounts[0]!.active!.id = 'run-2'
    bench.rerender(<AccountsTab {...bench.props} openExternal={openExternal} />)
    expect(screen.queryByRole('link')).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('disables operations while active and cancels the observed operation ID', () => {
    const active = { ...account, active: { id: 'run-1', operation: 'connect', phase: 'running', cancellable: true, authorizationUrl: 'https://vendor.test/login' } } as AccountView
    const bench = mount(active, true)
    expect(screen.getByRole('button', { name: 'Connect' })).toHaveProperty('disabled', true)
    expect(screen.getByRole('link', { name: 'Continue sign-in' })).toHaveProperty('href', 'https://vendor.test/login')
    expect(screen.getByRole('link')).toHaveProperty('rel', 'noopener noreferrer')
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(bench.cancel).toHaveBeenCalledWith('vendor', 'run-1')
    bench.state.authorizationIds = []
    bench.rerender(<AccountsTab {...bench.props} />)
    expect(screen.queryByRole('link')).toBeNull()
  })

  it('shows safe failure text and hides rejected authorization URLs', () => {
    const bench = mount({ ...account, lastOutcome: { operation: 'check', status: 'failed', error: { code: 'private-token-content', exitCode: 7 } } })
    expect(screen.getByRole('alert').textContent).toBe('The operation failed. Try again.')
    expect(document.body.textContent).not.toContain('private-token-content')
    bench.state.accounts = [{ ...account, active: { id: 'run-1', operation: 'connect', phase: 'running', cancellable: true, authorizationUrl: 'javascript:private-token-content' } }]
    bench.state.authorizationIds = ['run-1']
    bench.rerender(<AccountsTab {...bench.props} />)
    expect(screen.queryByRole('link')).toBeNull()
    expect(screen.getByRole('alert').textContent).toContain('unsupported sign-in link')
    expect(document.body.textContent).not.toContain('private-token-content')
  })

  it('requires an explicit replacement confirmation and renders the bot ID as text', () => {
    const bench = mount({ ...account, state: 'connected', botId: '<bot-17>',
      operations: [{ id: 'connect', label: 'Connect', confirmation: 'replace-bot' }] })
    expect(screen.getByText('Bot ID <bot-17>')).toBeTruthy()
    expect(document.querySelector('bot-17')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Connect' }))
    expect(bench.start).not.toHaveBeenCalled()
    let dialog = screen.getByRole('dialog', { name: 'Replace the bot for Vendor account?' })
    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    expect(bench.start).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole('button', { name: 'Connect' }))
    dialog = screen.getByRole('dialog', { name: 'Replace the bot for Vendor account?' })
    fireEvent.click(within(dialog).getByRole('button', { name: 'Replace bot' }))
    expect(bench.start).toHaveBeenCalledWith('vendor', 'connect', true)
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('renders vendor operation stages while preserving cancellation status', () => {
    const bench = mount({ ...account, active: { id: 'run-1', operation: 'connect', phase: 'running', stage: 'authorizing', cancellable: true } })
    expect(screen.getByRole('status').textContent).toBe('Waiting for authorization…')
    bench.state.accounts[0]!.active!.stage = 'checking'
    bench.rerender(<AccountsTab {...bench.props} />)
    expect(screen.getByRole('status').textContent).toBe('Checking account…')
    bench.state.accounts[0]!.active!.phase = 'cancelling'
    bench.rerender(<AccountsTab {...bench.props} />)
    expect(screen.getByRole('status').textContent).toBe('Cancelling…')
  })

  it.each([
    { kind: 'replace-app', operation: 'link-app', label: 'Link application', title: 'Replace the application for Vendor account?', action: 'Replace application' },
    { kind: 'sign-out', operation: 'sign-out', label: 'Sign out', title: 'Sign out of Vendor account?', action: 'Sign out' },
  ] as const)('confirms the Feishu $operation operation before sending consent', ({ kind, operation, label, title, action }) => {
    const bench = mount({ ...account, state: 'connected', operations: [{ id: operation, label, confirmation: kind }] })
    fireEvent.click(screen.getByRole('button', { name: label }))
    expect(bench.start).not.toHaveBeenCalled()
    const dialog = screen.getByRole('dialog', { name: title })
    fireEvent.click(within(dialog).getByRole('button', { name: action }))
    expect(bench.start).toHaveBeenCalledWith('vendor', operation, true)
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('shows the linked application and verified name as text, then reflects unavailable and signed-out states', () => {
    const bench = mount({ ...account, state: 'connected', appId: '<app-17>', userName: '<Fixture User>' })
    expect(screen.getByText('App ID <app-17>')).toBeTruthy()
    expect(screen.getByText('Signed in as <Fixture User>')).toBeTruthy()
    expect(document.querySelector('app-17')).toBeNull()
    for (const [value, label] of [
      ['not-installed', 'Connector not installed'], ['unconfigured', 'Application not linked'],
      ['signed-out', 'Signed out'], ['unverified', 'Account not verified'],
    ] as const) {
      bench.state.accounts[0]!.state = value
      bench.rerender(<AccountsTab {...bench.props} />)
      expect(screen.getByRole('status').textContent).toBe(label)
      expect(screen.queryByText('Signed in as <Fixture User>')).toBeNull()
    }
    for (const [stage, label] of [
      ['configuring', 'Linking application…'], ['verifying', 'Verifying account…'], ['signing-out', 'Signing out…'],
    ] as const) {
      bench.state.accounts[0]!.active = { id: 'run-1', operation: 'sign-in', phase: 'running', stage, cancellable: false }
      bench.rerender(<AccountsTab {...bench.props} />)
      expect(screen.getByRole('status').textContent).toBe(label)
    }
  })
})
