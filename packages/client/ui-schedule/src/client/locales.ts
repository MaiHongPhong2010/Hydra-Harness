/** Schedule manager copy. */
export const en = {
  title: 'Automation tasks', open: 'Open automation tasks', close: 'Close', refresh: 'Refresh', new: 'New task',
  enabled: 'Enabled', paused: 'Paused', ended: 'Ended', all: 'All', search: 'Search tasks', empty: 'No tasks match this view.',
  loading: 'Loading tasks…', name: 'Task name', prompt: 'Instruction', timing: 'Repeat', seconds: 'Interval in seconds',
  date: 'Date and time in your local time zone', time: 'Time', zone: 'Time zone', weekdays: 'Weekdays',
  expression: 'Calendar expression', rule: 'Calendar rule', destination: 'Destination', conversation: 'Conversation id',
  current: 'Existing conversation', reuse: 'Create a conversation and reuse it', each: 'Create a conversation for each run',
  directory: 'Workspace directory (optional)', preset: 'Agent preset (optional)', save: 'Save', discard: 'Discard',
  saving: 'Saving…', pause: 'Pause', resume: 'Resume', run: 'Run now', delete: 'Delete', cancel: 'Cancel',
  deleteTitle: 'Delete this task?', deleteHint: 'The task and saved delivery records will be removed. Conversations and delivered messages remain.',
  conflict: 'This task changed. Review your edits against the latest version before saving.', review: 'Review with my edits',
  missing: 'This task is no longer available. Your draft is retained.', active: 'This task is queued or running. Manage its current work in the linked conversation.',
  saved: 'Task saved.', deleted: 'Task deleted.', pending: 'This task already has a queued or running delivery.',
  history: 'Delivery records', historyHint: 'Records confirm inbox delivery, not successful execution.', noHistory: 'No saved deliveries.',
  more: 'Load older records', openConversation: 'Open conversation', previous: 'Next scheduled run',
  floor: 'The minimum run interval has not passed.', dirty: 'Save or discard your edits before changing task state.',
  clear: 'Clear ended tasks', clearTitle: 'Clear all ended tasks?', clearHint: 'Active and paused tasks will be retained.',
  kindAfter: 'After a delay', kindAt: 'Once', kindEvery: 'Every interval', kindDaily: 'Daily', kindWeekly: 'Weekly',
  kindCron: 'Custom calendar expression', kindRrule: 'Custom calendar rule',
} as const

/** Keys accepted by the Schedule dictionary. */
export type ScheduleKey = keyof typeof en
