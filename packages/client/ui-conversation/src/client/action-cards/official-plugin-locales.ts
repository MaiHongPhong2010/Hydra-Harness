/** Localized controls and outcomes for the native plugin recommendation body. */
export const en = {
  kind: 'Native plugin',
  loading: 'Loading plugin details…',
  enable: 'Enable',
  retry: 'Retry enabling',
  dismiss: 'Not now',
  working: 'Working…',
  scope: 'Applies to this Hydra profile',
  enabled: 'Enabled',
  alreadyEnabled: 'Already enabled in Plugins.',
  dismissed: 'Dismissed',
  restartRequired: 'Saved. Restart Hydra to apply.',
  failed: 'Could not enable the plugin. Retry or check Plugins.',
  unconfirmed: 'Could not confirm whether the plugin was enabled. Retry to check.',
  lookupFailed: 'Could not load this plugin’s details. Try again.',
  retryLookup: 'Try again',
  unavailable: 'This plugin cannot be enabled now. Check Plugins.',
  transport: 'Could not confirm the result. Refresh and try again.',
} satisfies Record<string, string>

/** Dictionary keys for the native recommendation body. */
export type OfficialPluginKey = keyof typeof en
