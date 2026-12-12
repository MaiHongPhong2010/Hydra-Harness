/** Shared Action Card frame and dismiss-only fallback copy. */
export const en = {
  expandBrief: 'Show more',
  collapseBrief: 'Show less',
  dismiss: 'Not now',
  dismissed: 'Dismissed',
  unavailable: 'This action is unavailable. Check the plugin in Plugins.',
  transport: 'Could not confirm the result. Reconnect and check the card before retrying.',
}
declare module '@hydraharness/harness-client-ui-slots' {
  interface LocaleNamespaceMap {
    /** Action Card summary and dismiss-only controls. */
    actionCards: keyof typeof en
  }
}
