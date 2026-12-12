/** Agent teamwork menu and read-only board copy. */
export const en = {
  tasks: 'Shared tasks', close: 'Close', title: 'Agent teamwork', on: 'On', off: 'Off',
  enable: 'Enable agent teamwork',
  description: 'Coordinate work and progress across agents with a shared task board for better results on complex tasks, with correspondingly higher token costs.',
  saveFailed: 'Could not confirm the agent teamwork setting was saved. Try again: {message}',
  disableTitle: 'Disable agent teamwork?',
  disableDescription: 'Disabling agent teamwork stops shared task tools and team coordination instructions. Tasks and conversations are retained.',
  disableWarning: 'Disabling it may affect cache reuse, increase subsequent token usage and costs, and affect collaboration on the current task.',
  cancel: 'Cancel', disable: 'Disable',
  failure: 'Invalid persisted task record: {message}',
  'progress.completed': '{count} completed', 'progress.active': '{count} in progress', 'progress.pending': '{count} pending',
  'status.pending': 'Pending', 'status.in_progress': 'In progress', 'status.completed': 'Completed',
  blocked: 'Blocked by dependencies', owner: 'Owner', unowned: 'Unowned', dependencies: 'Dependencies',
  writeScopes: 'Write scopes', writeWarnings: 'Advisory write warnings', taskDetails: 'Details for {subject}',
} as const

/** Translation keys owned by the Team UI. */
export type TeamKey = keyof typeof en
