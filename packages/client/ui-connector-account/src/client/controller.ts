/** Account snapshots, lifetime-owned updates and per-account operation requests. */
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { AccountApi, AccountState, AccountView } from './types.ts'

/** Owns native account reads and cancels outstanding browser requests on unload. */
export class AccountsController {
  /** Account state bound into the Settings entry by the slot renderer. */
  readonly state = createSnapshotStore<AccountState>({ accounts: [], pending: [], authorizationIds: [], error: false })
  private readonly abort = new AbortController()
  private readonly checked = new Set<string>()
  private visible = false
  private timer: ReturnType<typeof setTimeout> | undefined
  private reading: Promise<void> | undefined
  private request = 0
  private published = 0
  private following = false

  constructor(private readonly api: AccountApi) {}

  /** Follow Host updates until disposal, using visibility polling when the route is unavailable. */
  follow(): void {
    if (this.disposed() || this.following) return
    if (this.api.watch === undefined) { void this.refresh(); return }
    this.following = true
    this.clearTimer()
    void this.followChanges(this.api.watch)
  }

  /**
   * Read the initial roster without starting any account command.
   * @returns completion of the current read.
   */
  refresh(): Promise<void> {
    if (this.disposed()) return Promise.resolve()
    if (this.reading !== undefined) return this.reading
    const request = ++this.request
    this.reading = this.api.list(this.abort.signal).then(
      (accounts) => { this.receive(request, accounts) },
      () => { if (!this.disposed() && request >= this.published) this.state.update((state) => { state.error = true }) },
    ).finally(() => {
      this.reading = undefined
      this.schedule()
    })
    return this.reading
  }

  /**
   * Read account registrations after a committed configuration change.
   * @returns completion of a read started after the previous in-flight read.
   */
  refreshAfterChange(): Promise<void> {
    return this.reading === undefined ? this.refresh() : this.reading.then(() => this.refresh())
  }

  /**
   * Follow accounts while their Settings tab is selected.
   * @param visible - whether the tab is selected.
   */
  setVisible(visible: boolean): void {
    this.visible = visible
    this.clearTimer()
    if (!visible || this.disposed()) return
    this.checkUnseen()
    if (!this.following) void this.refresh()
  }

  /**
   * Start one advertised operation unless the account is already busy.
   * @param id - registered account ID.
   * @param operation - operation ID advertised by that account.
   * @param confirmed - whether the user confirmed the operation's replacement notice.
   * @returns completion of the acknowledged request.
   */
  async start(id: string, operation: string, confirmed?: boolean): Promise<void> {
    const account = this.state.getSnapshot().accounts.find(entry => entry.id === id)
    const selected = account?.operations.find(entry => entry.id === operation)
    if (account === undefined || account.active !== undefined || selected === undefined
      || (selected.confirmation !== undefined && confirmed !== true)) return
    await this.mutate(id, signal => this.api.start(id, operation, signal, confirmed), operation)
  }

  /**
   * Cancel the operation that the browser most recently observed on this account.
   * @param id - registered account ID.
   * @param operationId - current operation identity.
   * @returns completion of the acknowledged request.
   */
  async cancel(id: string, operationId: string): Promise<void> {
    const active = this.state.getSnapshot().accounts.find(entry => entry.id === id)?.active
    if (active?.id !== operationId || !active.cancellable || active.phase === 'cancelling') return
    await this.mutate(id, signal => this.api.cancel(id, operationId, signal))
  }

  /** Cancel pending reads and release the polling timer. */
  dispose(): void {
    this.visible = false
    this.clearTimer()
    this.abort.abort()
  }

  private async mutate(id: string, action: (signal: AbortSignal) => Promise<AccountView[]>, operation?: string): Promise<void> {
    if (this.disposed() || this.state.getSnapshot().pending.includes(id)) return
    const request = ++this.request
    this.published = request
    this.state.update((state) => { state.pending.push(id); state.error = false })
    this.clearTimer()
    try {
      const accounts = await action(this.abort.signal)
      const active = accounts.find(account => account.id === id)?.active
      const current = this.state.getSnapshot().accounts.find(account => account.id === id)?.active
      if (!this.disposed() && operation !== undefined && active?.operation === operation
        && (request >= this.published || current?.id === active.id)) {
        this.state.update((state) => { if (!state.authorizationIds.includes(active.id)) state.authorizationIds.push(active.id) })
      }
      this.receive(request, accounts)
    } catch {
      if (!this.disposed() && request >= this.published) this.state.update((state) => { state.error = true })
    } finally {
      if (!this.disposed()) {
        this.state.update((state) => { state.pending = state.pending.filter(entry => entry !== id) })
        this.schedule()
      }
    }
  }

  private receive(request: number, accounts: AccountView[]): void {
    if (this.disposed() || request < this.published) return
    this.published = request
    this.state.update((state) => {
      state.accounts = accounts
      state.authorizationIds = state.authorizationIds.filter(id => accounts.some(entry => entry.active?.id === id))
      state.error = false
    })
    for (const id of this.checked) if (!accounts.some(entry => entry.id === id)) this.checked.delete(id)
    if (this.visible) this.checkUnseen()
  }

  private checkUnseen(): void {
    for (const entry of this.state.getSnapshot().accounts) {
      if (this.checked.has(entry.id)) continue
      this.checked.add(entry.id)
      if (entry.state === 'unchecked' && entry.active === undefined) void this.start(entry.id, 'check')
    }
  }

  private clearTimer(): void {
    if (this.timer !== undefined) clearTimeout(this.timer)
    this.timer = undefined
  }

  private disposed(): boolean {
    return this.abort.signal.aborted
  }

  private schedule(): void {
    this.clearTimer()
    const state = this.state.getSnapshot()
    if (!this.visible || this.disposed() || this.following || state.pending.length > 0) return
    this.timer = setTimeout(() => { void this.refresh() }, state.accounts.some(entry => entry.active !== undefined) ? 1000 : 5000)
  }

  private async followChanges(watch: NonNullable<AccountApi['watch']>): Promise<void> {
    let retryMs = 500
    while (!this.disposed()) {
      try {
        const supported = await watch(this.abort.signal, (accounts) => {
          retryMs = 500
          this.receive(++this.request, accounts)
        })
        if (supported === 'denied') {
          if (!this.disposed()) this.state.update((state) => { state.error = true })
          return
        }
        if (!supported) {
          this.following = false
          await this.refreshAfterChange()
          return
        }
      } catch {
        // Fetch and frame failures retain the last accepted account snapshot until reconnect.
      }
      if (this.disposed()) return
      this.state.update((state) => { state.error = true })
      await new Promise<void>((resolve) => {
        if (this.disposed()) { resolve(); return }
        const release = (): void => {
          clearTimeout(timer)
          this.abort.signal.removeEventListener('abort', release)
          resolve()
        }
        const timer = setTimeout(release, retryMs)
        this.abort.signal.addEventListener('abort', release, { once: true })
      })
      retryMs = Math.min(retryMs * 2, 5000)
    }
  }
}
