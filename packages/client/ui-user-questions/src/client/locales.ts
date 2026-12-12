/** `question` namespace dictionaries. */

/** English dictionary (the key-set source of truth). */
export const en = {
  'error.incomplete': 'Please complete this question first.',
  'error.unanswered': 'Please select an option or enter a custom answer.',
  'nav.prev': 'Previous question',
  'nav.next': 'Next question',
  'nav.minimize': 'Collapse the question card',
  'nav.maximize': 'Expand the question card',
  'nav.close': 'Close question panel',
  'wait.continued': 'The agent continued. You can still answer this question.',
  'wait.remaining': 'Continuing in',
  'wait.paused': 'Waiting for your answer',
  'wait.takeTime': 'Take your time',
  'wait.continue': 'Continue',
  'review.title': 'Recorded answers',
  'review.skipped': 'Skipped',
  'nav.cancel': 'Dismiss all questions',
  'option.recommended': 'Recommended',
  'custom.placeholder': 'Type your answer',
  'action.skip': 'Skip this question',
  'action.next': 'Next',
  'plan.header': 'Plan review',
  'plan.approve': 'Approve',
  'plan.decline': 'Refuse',
  'plan.discuss': 'Chat about it',
} satisfies Record<string, string>

/** The question namespace key union. */
export type QuestionKey = keyof typeof en
