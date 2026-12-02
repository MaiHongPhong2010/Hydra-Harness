/** Layout preferences persisted by the Host and executed by the Desktop feature owner. */

/** Settings namespace for desktop chrome and panel behavior. */
export const DESKTOP_PREFERENCES_NAMESPACE = 'desktop-ui'

/** Durable Browser namespace shared with earlier desktop releases. */
export const BROWSER_SETTINGS_NAMESPACE = 'browser-electron'

/** Separate destinations preserve the user's choice for local development links. */
export interface BrowserDestinations {
  /** Destination for an ordinary external link. */
  webDestination: 'hydra' | 'system'
  /** Destination for a loopback link. */
  localDestination: 'hydra' | 'system'
}

/** Permission values also read by the legacy Browser. */
type BrowserPermission = 'allow' | 'ask' | 'block'

/** Settings enforced by the native desktop Browser. */
export interface NativeBrowserPreferences extends BrowserDestinations {
  downloadDirectory: string
  askWhereToSave: boolean
  downloadPolicy: BrowserPermission
  navigationPolicy: BrowserPermission
  uploadPolicy: BrowserPermission
  browserPermissions?: { browsing: BrowserPermission; downloads: BrowserPermission; uploads: BrowserPermission } | undefined
}

/** Scalar desktop preferences; the shell and close policy apply to new resources. */
export interface DesktopPreferences {
  /** Detected executable path, or automatic shell discovery. */
  terminalShell: string
  /** Close confirmation precedes window teardown. */
  closeConfirmation: 'never' | 'shortcut' | 'always'
  /** Global accelerator; empty disables it. */
  popoutHotkey: string
  /** Whether a popout creates a chat outside the selected project. */
  popoutStandalone: boolean
  /** Default destination for a clicked file. */
  fileOpenDestination: 'editor' | 'terminal' | 'system'
  /** Share the workspace tab host with a newly opened chat. */
  fullView: boolean
  /** Whether the title bar exposes the bottom panel control. */
  bottomPanelControl: boolean
  /** Default location of newly opened terminals. */
  terminalLocation: 'bottom' | 'right'
}
