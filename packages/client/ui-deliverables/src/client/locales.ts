/** `deliverables` namespace dictionaries. */

/** Dictionary namespace owned by this plugin. */
export const NS = 'deliverables'

/** English dictionary (the key-set source of truth). */
export const en = {
  'produced.label': 'Produced',
  'produced.moreOne': '+ 1 file',
  'produced.more': '+ {count} files',
  'produced.open': 'Open {name}',
  'produced.showInFolder': 'Show in folder',
  'presented.label': 'Deliverables',
  'presented.loading': 'Checking desktop availability…',
  'presented.hostError': 'Could not check the serving desktop.',
  'presented.missing': 'This file is no longer at its original location.',
  'presented.retry': 'Retry',
  'presented.destination': 'Opens on {name}',
  'presented.unavailable': 'Desktop opening is unavailable on {name}.',
  'presented.open': 'Open',
  'presented.opening': 'Opening…',
  'presented.revealAria': 'Show {name} in folder',
  'presented.revealing': 'Showing…',
  'presented.openError': 'Could not open this file. Try again.',
  'presented.opened': 'Sent to the desktop.',
  'presented.revealed': 'Sent to the file manager.',
  'presented.all': 'Show all {count} files',
  'presented.collapse': 'Show fewer files',
  'preview.label': 'Text preview of {name}',
  'preview.toggleAria': 'Preview text of {name}',
  'preview.open': 'Preview text',
  'preview.close': 'Close preview',
  'preview.loading': 'Loading text…',
  'preview.unavailable': 'Text preview is unavailable on this host.',
  'preview.missing': 'This file is no longer at its original location.',
  'preview.notText': 'This file cannot be previewed as text.',
  'preview.tooLarge': 'This text page exceeds the preview size limit.',
  'preview.empty': 'No lines on this page.',
  'preview.lines': 'Lines {first}–{last}',
  'preview.previous': 'Previous page',
  'preview.next': 'Next page',
  'preview.refresh': 'Refresh',
}

/** Union of this namespace's dictionary keys. */
export type DeliverablesKey = keyof typeof en
