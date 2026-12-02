/** Host registration for layout-owned scalar preferences. */
import type { Context } from '@hydraharness/cordis'
import z from '@hydraharness/schemastery'
import { settingsNamespace } from '@hydraharness/harness-settings'
import { BROWSER_SETTINGS_NAMESPACE, DESKTOP_PREFERENCES_NAMESPACE } from './preferences.ts'
import type { NativeBrowserPreferences, DesktopPreferences } from './preferences.ts'

/** Host-side layout composition. */
export interface Config {
  /** Register the existing Browser link and file transfer settings for the native Rust desktop. */
  nativeBrowserDestinations?: boolean
}

/** Host-side layout configuration schema. */
export const Config: z<Config> = z.object({ nativeBrowserDestinations: z.boolean().default(false) })

/**
 * Register desktop chrome preferences; the browser feature owner applies their accepted values.
 * @param ctx - owning Host plugin context.
 * @param config - active desktop composition.
 */
export function apply(ctx: Context, config: Config = {}): void {
  ctx.inject(['settings'], (sctx) => {
    sctx.settings.register<DesktopPreferences>(settingsNamespace(DESKTOP_PREFERENCES_NAMESPACE), z.object({
      terminalShell: z.string().default(''),
      closeConfirmation: z.union(['never', 'shortcut', 'always']).default('never'),
      popoutHotkey: z.string().default(''),
      popoutStandalone: z.boolean().default(false),
      fileOpenDestination: z.union(['editor', 'terminal', 'system']).default('editor'),
      fullView: z.boolean().default(false),
      bottomPanelControl: z.boolean().default(true),
      terminalLocation: z.union(['bottom', 'right']).default('bottom'),
    }))
    if (config.nativeBrowserDestinations) {
      const permission = () => z.union(['allow', 'ask', 'block'] as const).default('ask')
      sctx.settings.register<NativeBrowserPreferences>(settingsNamespace(BROWSER_SETTINGS_NAMESPACE), z.object({
        webDestination: z.union(['hydra', 'system'] as const).default('hydra'),
        localDestination: z.union(['hydra', 'system'] as const).default('hydra'),
        downloadDirectory: z.string().default(''),
        askWhereToSave: z.boolean().default(false),
        downloadPolicy: permission(),
        navigationPolicy: permission(),
        uploadPolicy: permission(),
        browserPermissions: z.union([z.const(undefined), z.object({
          browsing: permission(), downloads: permission(), uploads: permission(),
        }).loose()]).loose(),
      }))
    }
  })
}
