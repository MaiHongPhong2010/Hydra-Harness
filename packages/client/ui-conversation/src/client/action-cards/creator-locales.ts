/** Location choices and durable outcomes for personalized pages. */
export const en = {
  location: 'Location',
  leftSidebar: 'Left sidebar',
  rightSidebar: 'Right sidebar (unavailable)',
  page: 'Page',
  placementNotes: 'Placement notes (optional)',
  create: 'Create',
  retry: 'Retry creating',
  cancel: 'Cancel creation',
  undo: 'Undo',
  restore: 'Restore',
  dismiss: 'Not now',
  working: 'Working…',
  creating: 'Creating…',
  installing: 'Installing…',
  installed: 'Created',
  checkPlacement: 'Saved. Check the selected location.',
  removed: 'Removed',
  dismissed: 'Dismissed',
  failed: 'Could not create this page. Try again.',
  cancelled: 'Creation cancelled.',
  interrupted: 'Creation was interrupted. Try again.',
  unconfirmed: 'Could not confirm the result. Check the selected location before retrying.',
  unavailable: 'This page cannot be changed now. Check its status and try again.',
  unsupportedLocation: 'This location is unavailable. Choose the left sidebar or a page.',
  transport: 'Could not confirm the result. Reconnect and check the card before retrying.',
} satisfies Record<string, string>

/** Dictionary keys for the personalized-page body. */
export type CreatorKey = keyof typeof en
