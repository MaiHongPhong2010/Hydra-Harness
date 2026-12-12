/** Shell chrome and General-nav dictionaries; feature rows own their copy. */

/** English dictionary (the key-set source of truth). */
export const en = {
  'trigger': 'Settings',
  'title': 'Settings',
  'close': 'Close',
  'openDocument': 'Open configuration file',
  'openDocument.error': 'Could not open configuration file',
  'general.nav': 'General',
  'remoteAccess': 'Remote access',
  'recommendations.title': 'Personalized recommendations',
  'recommendations.description': 'Receive new suggestions tailored to your work. Previously proposed cards remain available.',
  'recommendations.saving': 'Saving…',
  'recommendations.saved': 'Saved',
  'recommendations.failed': 'Could not save recommendation settings.',
  'search': 'Search settings',
  'search.empty': 'No matching settings',
  'scope.label': 'Settings scope',
  'scope.global': 'Global settings',
  'scope.layer': 'Workspace file',
  'scope.shared': 'Shared settings',
  'scope.local': 'Personal overrides',
  'scope.loading': 'Loading workspace settings…',
  'scope.unavailable': 'Workspace settings could not be loaded.',
  'scope.untrusted': 'Project settings take effect after you trust this workspace.',
  'scope.revoke': 'Revoke workspace trust',
  'general.permissions': 'Permissions',
  'general.general': 'General',
  'general.composer': 'Composer',
  'general.popout': 'Popout Window',
  'general.notifications': 'Notifications',
  'general.toys': 'Toys',
  'general.data': 'Data management',
  'trust.allow': 'Trust workspace',
  'trust.title': 'Trust this workspace?',
  'trust.description': 'MCP servers, hooks, and agent presets in this workspace can run commands on your computer. Trust only a workspace whose contents you recognize. This permission applies to future edits until you revoke it.',
  'trust.cancel': 'Cancel',
} satisfies Record<string, string>

/** The settings namespace key union. */
export type SettingsKey = keyof typeof en
