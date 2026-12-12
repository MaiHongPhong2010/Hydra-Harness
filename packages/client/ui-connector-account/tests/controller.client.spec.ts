// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { AccountsController } from '../src/client/controller.ts'
import type { AccountApi, AccountView } from '../src/client/types.ts'

const account = (state: AccountView['state'] = 'unchecked'): AccountView => ({
  id: 'vendor', packageName: '@acme/vendor', title: 'Vendor', hint: '', state,
  operations: [{ id: 'check', label: 'Check' }, { id: 'connect', label: 'Connect' }, { id: 'disconnect', label: 'Disconnect' }],
})
const active = (): AccountView => ({ ...account('disconnected'), active: { id: 'run-1', operation: 'connect', phase: 'running', cancellable: true, authorizationUrl: 'https://vendor.test/login' } })
const flush = async () => { await Promise.resolve(); await Promise.resolve(); await Promise.resolve() }
afterEach(() => { vi.useRealTimers() })

function fixture(view = account()) {
  const api = {
    list: vi.fn(async (_signal: AbortSignal) => [view]),
    start: vi.fn(async () => [active()]),
    cancel: vi.fn(async (): Promise<AccountView[]> => [{ ...account('disconnected'), lastOutcome: { operation: 'connect', status: 'cancelled' } }]),
  } satisfies AccountApi
  return { api, controller: new AccountsController(api) }
}

describe('connector account request lifetime', () => {
  it('ignores a denied watch acknowledgement after disposal', async () => {
    const { api } = fixture(account('connected'))
    let finish!: (supported: 'denied') => void
    const controller = new AccountsController({ ...api, watch: () => new Promise((resolve) => { finish = resolve }) })
    controller.follow()
    controller.dispose()
    finish('denied')
    await flush()
    expect(controller.state.getSnapshot().error).toBe(false)
    expect(api.list).not.toHaveBeenCalled()
  })

  it('retains one owned authorization when two account entries acknowledge the same operation', async () => {
    const sibling = { ...account('disconnected'), id: 'sibling' }
    const first = active()
    const second = { ...active(), id: sibling.id }
    const { controller, api } = fixture(account('disconnected'))
    api.list.mockResolvedValueOnce([account('disconnected'), sibling])
    await controller.refresh()
    api.start.mockResolvedValueOnce([first, sibling])
    await controller.start('vendor', 'connect')
    api.start.mockResolvedValueOnce([first, second])
    await controller.start('sibling', 'connect')
    expect(controller.state.getSnapshot().authorizationIds).toEqual(['run-1'])
    expect(controller.state.getSnapshot().accounts).toEqual([first, second])
    controller.dispose()
  })

  it('shares an in-flight fallback read and makes refresh and follow inert after disposal', async () => {
    const { controller, api } = fixture(account('connected'))
    let release!: (accounts: AccountView[]) => void
    api.list.mockImplementationOnce(() => new Promise((resolve) => { release = resolve }))
    controller.follow()
    const first = controller.refresh()
    expect(controller.refresh()).toBe(first)
    expect(api.list).toHaveBeenCalledOnce()
    release([account('connected')])
    await first
    controller.dispose()
    await controller.refresh()
    controller.follow()
    await controller.start('vendor', 'check')
    expect(api.list).toHaveBeenCalledOnce()
    expect(api.start).not.toHaveBeenCalled()
  })

  it('reports a current read failure and ignores failure from a read superseded by an operation', async () => {
    const { controller, api } = fixture(account('connected'))
    api.list.mockRejectedValueOnce(new Error('read failed'))
    await controller.refresh()
    expect(controller.state.getSnapshot().error).toBe(true)
    await controller.refresh()
    let reject!: (error: Error) => void
    api.list.mockImplementationOnce(() => new Promise((_resolve, rejected) => { reject = rejected }))
    const reading = controller.refresh()
    await controller.start('vendor', 'connect')
    reject(new Error('obsolete failure'))
    await reading
    expect(controller.state.getSnapshot().error).toBe(false)
    expect(controller.state.getSnapshot().accounts[0]?.active?.id).toBe('run-1')
    controller.dispose()
  })

  it('does not publish operation completion or failure after disposal', async () => {
    for (const success of [false, true]) {
      const { controller, api } = fixture(account('connected'))
      await controller.refresh()
      let finish!: (accounts: AccountView[]) => void
      let fail!: (error: Error) => void
      api.start.mockImplementationOnce(() => new Promise((resolve, reject) => { finish = resolve; fail = reject }))
      const running = controller.start('vendor', 'connect')
      controller.dispose()
      if (success) finish([active()])
      else fail(new Error('late failure'))
      await running
      expect(controller.state.getSnapshot().accounts[0]?.state).toBe('connected')
      expect(controller.state.getSnapshot().authorizationIds).toEqual([])
      expect(controller.state.getSnapshot().error).toBe(false)
    }
  })

  it('polls an active operation faster and settles disposal initiated by a disconnect observer', async () => {
    vi.useFakeTimers()
    const { controller, api } = fixture(active())
    controller.setVisible(true)
    await flush()
    await vi.advanceTimersByTimeAsync(1000)
    expect(api.list.mock.calls.length).toBeGreaterThan(1)
    controller.dispose()
    const other = fixture(account('connected'))
    const following = new AccountsController({ ...other.api, watch: async () => true })
    const stop = following.state.subscribe(() => { if (following.state.getSnapshot().error) following.dispose() })
    following.follow()
    await flush()
    expect(following.state.getSnapshot().error).toBe(true)
    stop()
    following.dispose()
  })
  it('shares one stream while hidden and releases its request on disposal', async () => {
    vi.useFakeTimers()
    const { api: actions } = fixture(account('disconnected'))
    let push!: (accounts: AccountView[]) => void
    const watch = vi.fn((signal: AbortSignal, receive: typeof push) => new Promise<boolean>((resolve) => {
      push = receive
      signal.addEventListener('abort', () => { resolve(true) }, { once: true })
    }))
    const controller = new AccountsController({ ...actions, watch })
    controller.follow()
    controller.follow()
    push([account('connected')])
    expect(controller.state.getSnapshot().accounts[0]?.state).toBe('connected')
    controller.setVisible(true)
    controller.setVisible(false)
    await vi.advanceTimersByTimeAsync(20000)
    expect(watch).toHaveBeenCalledTimes(1)
    expect(actions.list).not.toHaveBeenCalled()
    push([])
    expect(controller.state.getSnapshot().accounts).toEqual([])
    controller.dispose()
    expect(watch.mock.calls[0]?.[0].aborted).toBe(true)
    await flush()
    expect(vi.getTimerCount()).toBe(0)
  })

  it('reconnects a failed stream while retaining accounts and falls back for an unsupported route', async () => {
    vi.useFakeTimers()
    const { api: actions } = fixture(account('connected'))
    const watch = vi.fn(async (_signal: AbortSignal, receive: (accounts: AccountView[]) => void): Promise<boolean> => {
      receive([account('disconnected')])
      throw new Error('Stream disconnected')
    })
    watch.mockImplementationOnce(async (_signal, receive) => { receive([account('connected')]); return true })
    watch.mockResolvedValueOnce(false)
    const controller = new AccountsController({ ...actions, watch })
    controller.follow()
    await flush()
    expect(controller.state.getSnapshot().accounts[0]?.state).toBe('connected')
    expect(controller.state.getSnapshot().error).toBe(true)
    await vi.advanceTimersByTimeAsync(500)
    expect(watch).toHaveBeenCalledTimes(2)
    expect(actions.list).toHaveBeenCalledTimes(1)
    controller.setVisible(true)
    await flush()
    await vi.advanceTimersByTimeAsync(5000)
    expect(actions.list).toHaveBeenCalledTimes(3)
    controller.dispose()
  })

  it('stops automatic account requests when the Host denies the stream', async () => {
    vi.useFakeTimers()
    const { api: actions } = fixture(account('connected'))
    const watch = vi.fn(async (): Promise<'denied'> => 'denied')
    const controller = new AccountsController({ ...actions, watch })
    controller.follow()
    await flush()
    controller.setVisible(true)
    await vi.advanceTimersByTimeAsync(20000)
    expect(controller.state.getSnapshot().error).toBe(true)
    expect(watch).toHaveBeenCalledTimes(1)
    expect(actions.list).not.toHaveBeenCalled()
    controller.dispose()
  })

  it('bounds consecutive failed reconnect delays and clears them on disposal', async () => {
    vi.useFakeTimers()
    const { api: actions } = fixture(account('connected'))
    const watch = vi.fn(async (): Promise<boolean> => { throw new Error('Offline') })
    const controller = new AccountsController({ ...actions, watch })
    controller.follow()
    await flush()
    for (const delay of [500, 1000, 2000, 4000, 5000, 5000]) await vi.advanceTimersByTimeAsync(delay)
    expect(watch).toHaveBeenCalledTimes(7)
    expect(actions.list).not.toHaveBeenCalled()
    controller.dispose()
    await flush()
    expect(vi.getTimerCount()).toBe(0)
  })

  it('keeps pushed state authoritative while retaining only its acknowledged authorization attempt', async () => {
    const { api: actions } = fixture(account('disconnected'))
    let push!: (accounts: AccountView[]) => void
    const watch = (signal: AbortSignal, receive: typeof push) => new Promise<boolean>((resolve) => {
      push = receive
      signal.addEventListener('abort', () => { resolve(true) }, { once: true })
    })
    const controller = new AccountsController({ ...actions, watch })
    controller.follow()
    push([account('disconnected')])
    let acknowledge!: (accounts: AccountView[]) => void
    actions.start.mockImplementationOnce(() => new Promise((resolve) => { acknowledge = resolve }))
    const started = controller.start('vendor', 'connect')
    push([{ ...active(), active: { ...active().active!, stage: 'checking' } }])
    acknowledge([active()])
    await started
    expect(controller.state.getSnapshot().accounts[0]?.active?.stage).toBe('checking')
    expect(controller.state.getSnapshot().authorizationIds).toEqual(['run-1'])
    actions.start.mockImplementationOnce(() => new Promise((resolve) => { acknowledge = resolve }))
    push([account('disconnected')])
    const finished = controller.start('vendor', 'connect')
    push([account('connected')])
    acknowledge([active()])
    await finished
    expect(controller.state.getSnapshot().accounts[0]?.state).toBe('connected')
    expect(controller.state.getSnapshot().authorizationIds).toEqual([])
    controller.dispose()
  })

  it('cancels reconnect backoff and rejects a late list snapshot after a pushed update', async () => {
    vi.useFakeTimers()
    const { api: actions } = fixture(account('disconnected'))
    let release!: (accounts: AccountView[]) => void
    actions.list.mockImplementationOnce(() => new Promise((resolve) => { release = resolve }))
    const watch = vi.fn(async (_signal: AbortSignal, receive: (accounts: AccountView[]) => void) => {
      receive([account('connected')])
      return true
    })
    const controller = new AccountsController({ ...actions, watch })
    const reading = controller.refresh()
    controller.follow()
    release([account('disconnected')])
    await reading
    expect(controller.state.getSnapshot().accounts[0]?.state).toBe('connected')
    controller.dispose()
    await flush()
    expect(vi.getTimerCount()).toBe(0)
    expect(watch).toHaveBeenCalledTimes(1)
  })

  it('checks once on visibility and polls only while selected', async () => {
    vi.useFakeTimers()
    const { controller, api } = fixture()
    api.start.mockResolvedValue([account('disconnected')])
    await controller.refresh()
    expect(api.start).not.toHaveBeenCalled()
    controller.setVisible(true)
    await flush()
    expect(api.start).toHaveBeenCalledTimes(1)
    expect(api.start.mock.calls[0]?.slice(0, 2)).toEqual(['vendor', 'check'])
    await vi.advanceTimersByTimeAsync(5000)
    expect(api.list).toHaveBeenCalledTimes(3)
    controller.setVisible(false)
    const calls = api.list.mock.calls.length
    await vi.advanceTimersByTimeAsync(15000)
    expect(api.list).toHaveBeenCalledTimes(calls)
    controller.setVisible(true)
    await flush()
    expect(api.start).toHaveBeenCalledTimes(1)
    controller.dispose()
    expect(vi.getTimerCount()).toBe(0)
  })

  it('blocks duplicate start and cancellation of another operation', async () => {
    const { controller, api } = fixture(account('disconnected'))
    await controller.refresh()
    let release!: (accounts: AccountView[]) => void
    api.start.mockImplementationOnce(() => new Promise((resolve) => { release = resolve }))
    const first = controller.start('vendor', 'connect')
    await controller.start('vendor', 'connect')
    expect(api.start).toHaveBeenCalledTimes(1)
    expect(controller.state.getSnapshot().pending).toEqual(['vendor'])
    release([active()])
    await first
    expect(controller.state.getSnapshot().authorizationIds).toEqual(['run-1'])
    await controller.cancel('vendor', 'stale-run')
    expect(api.cancel).not.toHaveBeenCalled()
    await controller.cancel('vendor', 'run-1')
    expect(api.cancel).toHaveBeenCalledWith('vendor', 'run-1', expect.any(AbortSignal))
    expect(controller.state.getSnapshot().authorizationIds).toEqual([])
    controller.dispose()
  })

  it('does not offer an operation observed from another browser', async () => {
    const { controller } = fixture(active())
    await controller.refresh()
    expect(controller.state.getSnapshot().accounts[0]?.active?.authorizationUrl).toContain('https:')
    expect(controller.state.getSnapshot().authorizationIds).toEqual([])
    controller.dispose()
  })

  it('withdraws MCP authorization ownership when a later attempt replaces the acknowledged one', async () => {
    const mcp = { ...account('signed-out'), id: 'mcp:work_docs', title: 'work_docs', packageName: 'mcp:work_docs' }
    const { controller, api } = fixture(mcp)
    await controller.refresh()
    api.start.mockResolvedValueOnce([{ ...mcp, active: {
      id: 'mcp-run-1', operation: 'connect', phase: 'running', stage: 'authorizing', cancellable: true,
      authorizationUrl: 'https://authorization.example/first',
    } }])
    await controller.start(mcp.id, 'connect')
    expect(controller.state.getSnapshot().authorizationIds).toEqual(['mcp-run-1'])
    api.list.mockResolvedValueOnce([{ ...mcp, active: {
      id: 'mcp-run-2', operation: 'connect', phase: 'running', stage: 'authorizing', cancellable: true,
      authorizationUrl: 'https://authorization.example/second',
    } }])
    await controller.refresh()
    expect(controller.state.getSnapshot().authorizationIds).toEqual([])
    await controller.cancel(mcp.id, 'mcp-run-1')
    expect(api.cancel).not.toHaveBeenCalled()
    controller.dispose()
  })

  it('fences a late roster response against a later command acknowledgement', async () => {
    const { controller, api } = fixture(account('disconnected'))
    await controller.refresh()
    let release!: (accounts: AccountView[]) => void
    api.list.mockImplementationOnce(() => new Promise((resolve) => { release = resolve }))
    const read = controller.refresh()
    await controller.start('vendor', 'connect')
    release([account('disconnected')])
    await read
    expect(controller.state.getSnapshot().accounts[0]?.active?.id).toBe('run-1')
    controller.dispose()
  })

  it('retains account state after failure and ignores late results after unload', async () => {
    const { controller, api } = fixture(account('connected'))
    await controller.refresh()
    api.start.mockRejectedValueOnce(new Error('private-token-content'))
    await controller.start('vendor', 'check')
    expect(controller.state.getSnapshot().error).toBe(true)
    expect(controller.state.getSnapshot().accounts[0]?.state).toBe('connected')
    let release!: (accounts: AccountView[]) => void
    api.list.mockImplementationOnce(() => new Promise((resolve) => { release = resolve }))
    const pending = controller.refresh()
    const signal = api.list.mock.calls.at(-1)?.[0]
    controller.dispose()
    expect(signal?.aborted).toBe(true)
    release([])
    await pending
    expect(controller.state.getSnapshot().accounts).toHaveLength(1)
  })

  it('requires confirmation before starting a replacement operation', async () => {
    const { controller, api } = fixture({ ...account('connected'), operations: [
      { id: 'connect', label: 'Replace bot', confirmation: 'replace-bot' },
    ] })
    await controller.refresh()
    await controller.start('vendor', 'connect')
    expect(api.start).not.toHaveBeenCalled()
    await controller.start('vendor', 'connect', true)
    expect(api.start).toHaveBeenCalledWith('vendor', 'connect', expect.any(AbortSignal), true)
    controller.dispose()
  })

  it.each(['replace-app', 'sign-out'] as const)('requires explicit consent for a %s operation', async (confirmation) => {
    const operation = confirmation === 'replace-app' ? 'link-app' : 'sign-out'
    const { controller, api } = fixture({ ...account('connected'), operations: [
      { id: operation, label: operation, confirmation },
    ] })
    await controller.refresh()
    await controller.start('vendor', operation)
    expect(api.start).not.toHaveBeenCalled()
    await controller.start('vendor', operation, true)
    expect(api.start).toHaveBeenCalledWith('vendor', operation, expect.any(AbortSignal), true)
    controller.dispose()
  })
})
