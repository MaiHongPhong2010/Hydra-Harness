/** Settings-owned navigation from feature actions into the mounted Plugins page. */
import { Service, type Context } from '@hydraharness/cordis'
import { createSnapshotStore, type SnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { SettingsTarget } from '@hydraharness/harness-api-remotes/client'
import type { SettingsScopeBinder } from './settings-scope.ts'

/** A destination whose section and requested tab must both be mounted. */
export interface SettingsNavigationDestination {
  section: 'plugins'
  tab: 'all' | 'connector-accounts'
  /** Omission preserves the catalog document; connector accounts always use global settings. */
  target?: SettingsTarget
}

/** One accepted navigation gesture, shared by the shell and its Plugins section. */
export interface SettingsNavigationRequest {
  id: number
  section: 'plugins'
  tab: 'all' | 'connector-accounts'
}

/** Live navigation capabilities contributed by the settings shell. */
export interface SettingsNavigationAvailability {
  plugins: boolean
  connectorAccounts: boolean
}

/** The shell derives this source from its live section and Plugins-tab ledgers. */
export interface SettingsNavigationSource {
  /** @returns the destinations currently present in the shell's section and tab ledgers. */
  getSnapshot: () => SettingsNavigationAvailability
  /**
   * @param listener - called when section or tab registration changes.
   * @returns disposer removing the ledger listeners.
   */
  subscribe: (listener: () => void) => () => void
}

declare module '@hydraharness/cordis' {
  interface Context {
    settingsNavigation: SettingsNavigationService
  }
}

/** Opens mounted Plugins tabs through the existing Settings shell. */
export class SettingsNavigationService extends Service {
  /** Whether the mounted shell can show each supported destination. */
  readonly availability: SnapshotStore<SettingsNavigationAvailability> = createSnapshotStore({ plugins: false, connectorAccounts: false })
  /** Accepted gestures consumed through the shell's and section's injected hooks. */
  readonly requests: SnapshotStore<SettingsNavigationRequest | null> = createSnapshotStore<SettingsNavigationRequest | null>(null)
  private source: SettingsNavigationSource | undefined
  private detachSource: (() => void) | undefined
  private generation = 0
  private requestId = 0
  private disposed = false

  /**
   * @param ctx - settings provider context.
   * @param scope - existing document selector, shared with Settings forms.
   */
  constructor(ctx: Context, private readonly scope: Pick<SettingsScopeBinder, 'selectTarget'>) {
    super(ctx, 'settingsNavigation')
    ctx.effect(() => () => {
      this.disposed = true
      this.generation += 1
      this.detachSource?.()
    }, 'ui-settings: navigation lifetime')
  }

  /**
   * Attach the one mounted shell's dynamic destination availability.
   * @param source - current section/tab availability and ledger subscription.
   * @returns disposer withdrawing this shell's navigation capability.
   */
  register(source: SettingsNavigationSource): () => void {
    if (this.disposed) throw new Error('Settings navigation is disposed')
    if (this.source !== undefined) throw new Error('Settings navigation already has a shell')
    this.source = source
    const publish = () => {
      if (this.disposed || this.source !== source) return
      const next = source.getSnapshot()
      const previous = this.availability.getSnapshot()
      if (previous.plugins !== next.plugins || previous.connectorAccounts !== next.connectorAccounts) this.availability.set(next)
    }
    const stop = source.subscribe(publish)
    publish()
    let detached = false
    const detach = () => {
      if (detached) return
      detached = true
      stop()
      if (this.source !== source) return
      this.source = undefined
      this.detachSource = undefined
      this.generation += 1
      this.availability.set({ plugins: false, connectorAccounts: false })
      this.requests.set(null)
    }
    this.detachSource = detach
    return detach
  }

  /**
   * Select the requested document, then open its registered Plugins tab.
   * @param destination - requested tab and optional document; connector accounts reject workspace targets.
   * @returns false when the destination is absent or a newer gesture superseded this one.
   */
  async open(destination: SettingsNavigationDestination): Promise<boolean> {
    if (destination.tab === 'connector-accounts' && destination.target?.workspaceId !== undefined) return false
    if (!this.canOpen(destination.tab)) return false
    const generation = ++this.generation
    const target = destination.tab === 'connector-accounts' ? {} : destination.target
    if (target !== undefined) await this.scope.selectTarget(target)
    if (generation !== this.generation || !this.canOpen(destination.tab)) return false
    this.requests.set({ id: ++this.requestId, section: destination.section, tab: destination.tab })
    return true
  }

  private canOpen(tab: SettingsNavigationDestination['tab']): boolean {
    if (this.disposed || this.source === undefined) return false
    const available = this.source.getSnapshot()
    return tab === 'all' ? available.plugins : available.connectorAccounts
  }
}
