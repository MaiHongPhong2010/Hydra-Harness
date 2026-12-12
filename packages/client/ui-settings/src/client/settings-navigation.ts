/** Settings-owned navigation from feature actions into the mounted Plugins page. */
import { Service, type Context } from '@hydraharness/cordis'
import { createSnapshotStore, type SnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { SettingsTarget } from '@hydraharness/harness-api-remotes/client'
import type { SettingsScopeBinder } from './settings-scope.ts'

/** A destination whose section and main catalog tab must both be mounted. */
export interface SettingsNavigationDestination {
  section: 'plugins'
  tab: 'all'
  /** Omitted preserves the selected document; {} selects global settings. */
  target?: SettingsTarget
}

/** One accepted navigation gesture, shared by the shell and its Plugins section. */
export interface SettingsNavigationRequest {
  id: number
  section: 'plugins'
  tab: 'all'
}

/** Live navigation capabilities contributed by the settings shell. */
export interface SettingsNavigationAvailability {
  plugins: boolean
}

/** The shell derives this source from its live section and Plugins-tab ledgers. */
export interface SettingsNavigationSource {
  /** @returns whether the shell currently contains the Plugins catalog. */
  getSnapshot: () => boolean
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

/** Opens the existing Plugins catalog without introducing another settings surface. */
export class SettingsNavigationService extends Service {
  /** Whether the mounted shell can show the main Plugins catalog. */
  readonly availability: SnapshotStore<SettingsNavigationAvailability> = createSnapshotStore({ plugins: false })
  /** Accepted gestures consumed through the shell's and section's injected hooks. */
  readonly requests: SnapshotStore<SettingsNavigationRequest | null> = createSnapshotStore<SettingsNavigationRequest | null>(null)
  private source: SettingsNavigationSource | undefined
  private generation = 0
  private requestId = 0
  private disposed = false

  /**
   * @param ctx - settings provider context.
   * @param scope - existing document selector, shared with Settings forms.
   */
  constructor(ctx: Context, private readonly scope: Pick<SettingsScopeBinder, 'selectTarget'>) {
    super(ctx, 'settingsNavigation')
    ctx.effect(() => () => { this.disposed = true; this.generation += 1 }, 'ui-settings: navigation lifetime')
  }

  /**
   * Attach the one mounted shell's dynamic catalog capability.
   * @param source - current section/tab availability and ledger subscription.
   * @returns disposer withdrawing this shell's navigation capability.
   */
  register(source: SettingsNavigationSource): () => void {
    if (this.source !== undefined) throw new Error('Settings navigation already has a shell')
    this.source = source
    const publish = () => {
      const plugins = !this.disposed && source.getSnapshot()
      if (this.availability.getSnapshot().plugins !== plugins) this.availability.set({ plugins })
    }
    const stop = source.subscribe(publish)
    publish()
    return () => {
      stop()
      if (this.source !== source) return
      this.source = undefined
      this.generation += 1
      this.availability.set({ plugins: false })
      this.requests.set(null)
    }
  }

  /**
   * Select the requested document, then open its actual main Plugins tab.
   * @param destination - catalog destination and optional explicit settings document.
   * @returns false when no mounted catalog exists or a newer gesture superseded this one.
   */
  async open(destination: SettingsNavigationDestination): Promise<boolean> {
    if (!this.canOpen()) return false
    const generation = ++this.generation
    if (destination.target !== undefined) await this.scope.selectTarget(destination.target)
    if (generation !== this.generation || !this.canOpen()) return false
    this.requests.set({ id: ++this.requestId, section: destination.section, tab: destination.tab })
    return true
  }

  private canOpen(): boolean {
    return !this.disposed && this.source?.getSnapshot() === true
  }
}
