/**
 * `model` namespace dictionaries.
 *
 * `trigger.selectAria` reads identically to `trigger.fallback` today and is
 * still a separate key: the visible fallback label and the accessible name of
 * an unset trigger are free to diverge per locale, and folding it into
 * `trigger.aria` would announce the degenerate "Select model, current Select
 * model".
 */

/** English dictionary (the key-set source of truth). */
export const en = {
  'command.description': 'Select the model for this conversation',
  'command.unavailable': 'Model controls are unavailable for addressed subagent sessions.',
  'command.modelUnavailable': 'The selected model is unavailable. Use /model to select an available model.',
  'command.stale': 'The selected model or its options changed. Reopen the command and choose again.',
  'reasoning.description': 'Select reasoning effort for the current model',
  'reasoning.unsupported': 'The selected model does not provide reasoning effort choices.',
  'fast.description': 'Select the global processing tier for supported models',
  'fast.standard': 'Standard',
  'fast.priority': 'Priority',
  'fast.scope': 'Global preference for supported models in all sessions. Priority may cost more.',
  'fast.unsupported': 'The selected model does not support processing tier selection. No preference was changed.',
  'fast.unavailable': 'Processing tier settings are unavailable. No preference was changed.',
  'fast.readOnly': 'Processing tier settings are read-only. No preference was changed.',
  'fast.saveError': 'The processing tier was not saved. Try again.',
  'fast.confirmTitle': 'Enable Priority processing?',
  'fast.confirmDescription': 'This changes the global processing preference for supported models in all sessions. Priority may incur additional provider charges.',
  'fast.acknowledge': 'I understand this is a global preference and may cost more.',
  'fast.cancel': 'Cancel',
  'fast.confirm': 'Enable Priority',
  'option.loadError': 'Catalog failed to load: {message}',
  'trigger.fallback': 'Select model',
  'trigger.selectAria': 'Select model',
  'trigger.aria': 'Select model, current {model}',
  'trigger.ariaEffort': 'Select model, current {model}, reasoning effort {effort}',
  'menu.aria': 'Model and reasoning effort',
  'menu.model': 'Model',
  'menu.effort': 'Effort',
  'menu.imageModel': 'Image model',
  'menu.videoModel': 'Video model',
  'menu.back': 'Back',
  'generation.automatic': 'Automatic fallback',
  'generation.unavailable': 'Selected model unavailable',
  'effort.providerDefault': 'Default',
  'status.loading': 'Refreshing model list…',
  'error.action': 'Model operation failed: {message}',
  'action.reload': 'Reload',
  'warning.groupLoad': '{name} failed to load: {message}',
  'empty.models': 'No models available.',
  'blocked.composer': 'This model is unavailable — select one to continue',
  'empty.efforts': 'This model provides no reasoning effort levels.',
} satisfies Record<string, string>

/** The model namespace key union. */
export type ModelKey = keyof typeof en
