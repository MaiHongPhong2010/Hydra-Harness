/** Desktop preference IPC and capability state. */
import type { DesktopPreferences } from '../preferences.ts'
import type { WorkspaceId, SessionId } from '@hydraharness/harness-client-runtime/client'
import type { ThemePreference } from '@hydraharness/harness-client-ui-theme/client'

/** Preferences executed and validated by the native window owner. */
export type NativePreferences = Pick<DesktopPreferences, 'terminalShell' | 'closeConfirmation' | 'popoutHotkey' | 'popoutStandalone'>

/** Current OS capabilities; startup is read from the operating system. */
export interface NativePreferencesStatus {
  shells: { value: string; label: string }[]
  startup: { enabled?: boolean; available: boolean }
  notifications: boolean
  /** Effective global key reported by the platform after assignment. */
  popoutTrigger?: string | null
  preferences: Partial<NativePreferences>
}

/** Settings that a trusted native window can validate and apply. */
export interface NativeSettingsApi {
  /** Fields implemented by the window owner. Omitted by full implementations. */
  readonly fields?: readonly (keyof NativePreferences)[]
  /** Whether this renderer applies Host updates to app-wide native preferences. Defaults to true. */
  readonly applySavedPreferences?: boolean
  /** @returns current discovered shells, startup state and notification support. */
  status(): Promise<NativePreferencesStatus>
  /**
   * Apply a validated native preference; hotkey conflicts preserve the old registration.
   * @param value - changed native preference fields.
   * @returns native accepted values.
   */
  configure(value: Partial<NativePreferences>): Promise<Partial<NativePreferences>>
  /** Open the operating system's startup-app settings. */
  openStartup?(): Promise<void>
  /**
   * Apply the saved appearance to native widgets.
   * @param preference - the explicit choice or the system default.
   */
  setAppearance?(preference: ThemePreference): void
  /**
   * Publish this window's selected project for the new-chat shortcut.
   * @param workspaceId - selected project, or undefined when no project is selected.
   */
  setContext?(workspaceId: WorkspaceId | undefined): void
  /** Native notification support when supplied by the window owner. */
  readonly notifications?: NativeNotificationApi
}

/** Native delivery and access to the operating system's display permissions. */
export interface NativeNotificationApi {
  openNotificationSettings(): Promise<void>
  /**
   * Deliver once across all trusted windows, with a chat-specific click target.
   * @param value - bounded notification fields and deduplication identity.
   * @returns whether a new notification was submitted.
   */
  notify(value: { id: string; sessionId: SessionId; title: string; body: string; silent: boolean; kind: 'completion' | 'question'; completionPolicy: 'never' | 'background' | 'always' }): Promise<{ delivered: boolean; reason?: string }>
}

/** Additional allowlisted operations on the legacy desktop bridge. */
export interface NativePreferencesApi extends NativeSettingsApi, NativeNotificationApi {
  /**
   * Publish the selected project for the global popout shortcut.
   * @param workspaceId - selected project, or no project.
   */
  setContext(workspaceId: WorkspaceId | undefined): void
}

/** Native discovery and execution failures projected to settings rows. */
export interface NativePreferencesSnapshot {
  status?: NativePreferencesStatus
  error?: string | undefined
}
