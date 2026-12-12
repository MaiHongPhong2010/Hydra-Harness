/**
 * LayoutController: the cross-plugin panel-action face behind ctx.layout.
 * Panel geometry itself lives in the root entry's layout store (stores.ts);
 * the current-session selection lives with the runtime sessions service, and
 * the per-session active view dissolved into ui-conversation's session store
 * (its only consumer). What remains here is the contract other plugins'
 * apply worlds reach for panel transitions (sidebar toggle from ui-sidebar,
 * details open/close from ui-conversation) — writes stay inside the store's
 * declared action set, delivered as the registration's bound actions.
 */
import type { BoundActions } from '@hydraharness/harness-client-ui-slots'
import type { createLayoutStore } from './stores.ts'
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'

/** One transient request transferred into a right-panel tab on admission. */
export interface ResourceChatRequest {
  readonly sequence: number
  readonly address: string
}

/** The layout store's bound action set (framework-baked, draft params peeled). */
export type PanelActions = BoundActions<ReturnType<typeof createLayoutStore>>

/**
 * The outward layout face (`ctx.layout`): the panel transitions other
 * plugins may trigger — and exactly what a test fake must supply. The
 * attachPanels wiring hook stays on the concrete class (root-entry assembly
 * only).
 */
export interface ILayout {
  /** Toggle the sidebar panel (closed ⟷ contract default width). */
  toggleSidebar(): void
  /** Open the details panel (no-op when already open). */
  openDetails(): void
  /** Close the details panel. */
  closeDetails(): void
  /**
   * Open an addressed conversation beside the primary conversation.
   * @param address - resource URL whose provider retains the addressed session.
   */
  openResourceChat(address: string): void
}

/** Cross-plugin panel-action face (ctx.layout). */
export class LayoutController implements ILayout {
  #panels: PanelActions | undefined
  #resourceChatSequence = 0
  /** Transient request source; addresses never enter persisted layout preferences. */
  readonly resourceChatRequest = createSnapshotStore<ResourceChatRequest | undefined>(undefined)

  /** @inheritdoc */
  openResourceChat(address: string): void {
    this.resourceChatRequest.set({ address, sequence: ++this.#resourceChatSequence })
  }

  /**
   * Clear a request after the tab host accepts it, preserving a newer request.
   * @param sequence - accepted request identity.
   */
  consumeResourceChatRequest(sequence: number): void {
    if (this.resourceChatRequest.getSnapshot()?.sequence === sequence) this.resourceChatRequest.set(undefined)
  }

  /**
   * Adopt the root entry's bound store actions. Called from the root
   * registration's inject hook (a sanctioned assembly side effect), so the
   * face is live from the entry's first render; on entry re-register the
   * fresh actions overwrite the stale set.
   * @param actions - bound actions of the entry's layout store instance.
   */
  attachPanels(actions: PanelActions): void {
    this.#panels = actions
  }

  /** Toggle the sidebar panel (closed ⟷ contract default width). */
  toggleSidebar(): void {
    this.#require().toggleSidebar()
  }

  /** Open the details panel (no-op when already open). */
  openDetails(): void {
    this.#require().openDetails()
  }

  /** Close the details panel. */
  closeDetails(): void {
    this.#require().closeDetails()
  }

  #require(): PanelActions {
    // Callers are UI gestures, which cannot fire before the root entry
    // rendered (the inject hook runs in its first render) — reaching this
    // unwired is a boot-order bug, not a race to tolerate.
    if (this.#panels === undefined) throw new Error('layout: panel actions not wired (root entry not mounted)')
    return this.#panels
  }
}
