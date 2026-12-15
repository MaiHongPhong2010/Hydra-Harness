/**
 * Client slash command registrations shared by input owners and the command menu.
 * Conversation contributes commands without importing its own overlay implementation.
 */
import type { ClientSessionContext } from '../types.ts'

/** A client operation without a selection popup. Only opt-in commands consume arguments. */
export interface CommandAction {
  readonly kind: 'action'
  readonly acceptsArgs?: boolean
  /** Run on selection or exact submission. Reject to retain the draft and report the failure. */
  run(session: ClientSessionContext, args: string): void | Promise<void>
}

/** Client command registration available to plugins that contribute to the input overlay. */
export interface CommandRegistry {
  /** Register a unique command name and return its disposer. */
  register(contribution: CommandContribution): () => void
}

/** Copy for an option that must be acknowledged before onSelect can run. */
export interface SelectConfirmation {
  readonly title: string
  readonly description: string
  readonly acknowledgeLabel: string
  readonly cancelLabel: string
  readonly confirmLabel: string
}

/** One option row of a popupSelect shell. */
export interface SelectOption {
  readonly id: string
  readonly label: string
  readonly detail?: string
  readonly active?: boolean
  /** Show a high-risk option and its confirmation action in red. */
  readonly danger?: boolean
  /** Optional in-page risk gate owned by the shared popup shell. */
  readonly confirmation?: SelectConfirmation
}

/**
 * Business registration for the popupSelect command kind. Data is
 * self-served: options/onSelect use the business package's own protocol.
 * The shell component is owned by ui-commands; business never sees it. Both
 * callbacks receive the ClientSessionContext captured at popup open.
 */
export type CommandUiSpec = {
  readonly kind: 'popupSelect'
  options(session: ClientSessionContext, signal: AbortSignal): Promise<readonly SelectOption[]>
  onSelect(option: SelectOption, session: ClientSessionContext): void | Promise<void>
}

/**
 * One client-owned command contribution: a slash-menu entry whose behavior
 * lives entirely on the client (no host descriptor). Merged with the host
 * catalog by name — a collision with a host command fails loud at candidate
 * synthesis, never shadows.
 */
export interface CommandContribution {
  /** Command name without the leading slash (unique across contributions). */
  readonly name: string
  /** Menu row description. */
  readonly description: string
  /** Capability filter, called with a fresh projection per candidate pass. */
  available(session: ClientSessionContext): boolean
  /** The operation runs against the session captured when the user invoked it. */
  readonly ui: CommandUiSpec | CommandAction
}
