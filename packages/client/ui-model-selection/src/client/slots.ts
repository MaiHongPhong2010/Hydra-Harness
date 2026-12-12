/**
 * ModelSelect's injected face. The target 'conversation.input.model' seat is
 * declared (children table) and typed by ui-conversation's composer-bar
 * entry; this package only contributes the single occupant, so no SlotMap
 * merge lives here.
 */
import type { ModelSelection } from '@hydraharness/harness-api-remotes/client'
import type { SnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { ModelDirectoryState } from './directory.ts'
import type { GenerationMenuFace } from './GenerationMenu.tsx'

/** A plugin-owned pane in the model menu. */
export interface ModelMenuPane {
  readonly key: string
  readonly title: string
}

/** Currency supplied to additive model-menu options. */
export interface ModelMenuOptionsOwnerProps {
  readonly locked: boolean
  /**
   * Open one plugin-owned settings pane without changing the model selection.
   * @param pane - contribution key and localized heading.
   */
  openPane: (pane: ModelMenuPane) => void
}

/** Currency supplied to the active plugin-owned model-menu pane. */
export interface ModelMenuPaneOwnerProps {
  readonly locked: boolean
  /** Close the menu and restore focus to its model trigger. */
  dismiss: () => void
  /**
   * Report an operation failure through the model menu's existing toast.
   * @param message - localized feature-owned failure.
   */
  reportFailure: (message: string) => void
}

declare module '@hydraharness/harness-client-ui-slots' {
  interface SlotMap {
    /** Feature-owned rows appended to the model menu. */
    'conversation.input.model.options': { kind: 'list'; scope: 'session'; owner: ModelMenuOptionsOwnerProps }
    /** Settings pane selected by an additive model-menu row. */
    'conversation.input.model.pane': { kind: 'keyed'; scope: 'session'; owner: ModelMenuPaneOwnerProps }
  }
}

/** Injected business face of the composer model seat. */
export interface ModelSelectInjected {
  /** Whether this session supports Agent-bound model inspection and selection. */
  available: boolean
  /** Global image/video preferences; absent when the settings service is not composed. */
  generation?: GenerationMenuFace
  /** The session's shared directory store (same instance the /model popup reads). */
  directory: SnapshotStore<ModelDirectoryState>
  /** Refresh the advisory directory (fire-and-forget; errors land on the store). */
  load: () => void
  /**
   * Select a complete provider/model/reasoning selection.
   * @param selection - model selection and optional adapter-owned effort.
   * @returns whether the host accepted the selection.
   */
  select: (selection: ModelSelection) => Promise<boolean>
}
