/** Preserve stored timing and destination unless the user changes that field group. */
import type { Draft, Target, Task, Timing } from './types.ts'

const TIMING_FIELDS = ['kind', 'seconds', 'at', 'time', 'zone', 'weekdays', 'expression', 'rule'] as const
const TARGET_FIELDS = ['destination', 'sessionId', 'cwd', 'preset'] as const

function localInstant(value: Date): string {
  return new Date(value.getTime() - value.getTimezoneOffset() * 60_000).toISOString().slice(0, 23)
}

/**
 * Start an editor without rewriting stored recurrence data.
 * @param task - authoritative baseline, or null for creation.
 * @param sessionId - optional conversation destination for creation.
 * @returns an independent draft.
 */
export function createDraft(task: Task | null, sessionId = ''): Draft {
  const target = task?.target
  return {
    baseline: task, title: task?.title ?? '', prompt: task?.prompt ?? '', kind: task?.kind ?? 'at',
    seconds: String(task?.afterSeconds ?? task?.everySeconds ?? 3600),
    at: localInstant(task === null ? new Date(Date.now() + 3_600_000) : new Date(task.scheduledAt)),
    time: task?.time ?? '09:00:00', zone: task?.timeZone ?? Intl.DateTimeFormat().resolvedOptions().timeZone,
    weekdays: [...task?.weekdays ?? [1]], expression: task?.expression ?? '0 9 * * *', rule: task?.rrule ?? '',
    destination: target?.kind ?? (sessionId === '' ? 'new_once' : 'session'),
    sessionId: target?.kind === 'session' ? target.sessionId : sessionId,
    cwd: target?.kind !== 'session' ? target?.create?.cwd ?? '' : '',
    preset: target?.kind !== 'session' ? target?.create?.agentPreset ?? '' : '',
  }
}

function changed(draft: Draft, fields: readonly (keyof Draft)[]): boolean {
  if (draft.baseline === null) return true
  const baseline = createDraft(draft.baseline)
  return fields.some(key => JSON.stringify(draft[key]) !== JSON.stringify(baseline[key]))
}

/**
 * Resolve the selected timing controls; the Host validates calendar semantics.
 * @param draft - current editor values.
 * @returns the typed Schedule timing.
 */
export function timingOf(draft: Draft): Timing {
  switch (draft.kind) {
    case 'after': return { kind: 'after', after_seconds: Number(draft.seconds) }
    case 'every': return { kind: 'every', every_seconds: Number(draft.seconds) }
    case 'at': return { kind: 'at', at: new Date(draft.at).toISOString() }
    case 'daily': return { kind: 'daily', daily: { time: draft.time, time_zone: draft.zone } }
    case 'weekly': return { kind: 'weekly', weekly: { time: draft.time, time_zone: draft.zone, weekdays: draft.weekdays } }
    case 'cron': return { kind: 'cron', cron: { expression: draft.expression, time_zone: draft.zone } }
    case 'rrule': return { kind: 'rrule', rrule: draft.rule }
  }
}

function targetOf(draft: Draft): Target {
  if (draft.destination === 'session') return { kind: 'session', sessionId: draft.sessionId.trim() }
  return { kind: draft.destination, create: {
    ...(draft.cwd.trim() === '' ? {} : { cwd: draft.cwd.trim() }),
    ...(draft.preset.trim() === '' ? {} : { agentPreset: draft.preset.trim() }),
  } }
}

/**
 * Construct only changed groups, retaining the Host's stored occurrence for content-only edits.
 * @param draft - values and original CAS baseline.
 * @returns a create body or an update patch.
 */
export function patchOf(draft: Draft): Record<string, unknown> {
  return {
    ...(changed(draft, ['title']) ? { title: draft.title.trim() } : {}),
    ...(changed(draft, ['prompt']) ? { prompt: draft.prompt.trim() } : {}),
    ...(changed(draft, TIMING_FIELDS) ? { timing: timingOf(draft) } : {}),
    ...(changed(draft, TARGET_FIELDS) ? { target: targetOf(draft) } : {}),
  }
}

/**
 * Detect meaningful groups without materializing incomplete timing controls.
 * @param draft - current editor values.
 * @returns whether a create or update can change the Host record.
 */
export function isDirty(draft: Draft): boolean {
  return changed(draft, ['title', 'prompt', ...TIMING_FIELDS, ...TARGET_FIELDS])
}

/**
 * Check required visible fields before asking the Host to validate the rule.
 * @param draft - current editor values.
 * @returns the field to correct, or null.
 */
export function draftError(draft: Draft): string | null {
  if (draft.title.trim() === '' || draft.title.trim().length > 120) return 'Enter a task name of 1–120 characters.'
  if (draft.prompt.trim() === '') return 'Enter an instruction.'
  if (draft.destination === 'session' && draft.sessionId.trim() === '') return 'Choose a conversation.'
  if (changed(draft, TIMING_FIELDS)) {
    if (draft.kind === 'after' || draft.kind === 'every') {
      const seconds = Number(draft.seconds)
      if (!Number.isSafeInteger(seconds) || seconds < (draft.kind === 'every' ? 60 : 1)) return 'Enter a valid interval in seconds; repeating intervals start at 60 seconds.'
    }
    if (draft.kind === 'at' && (!Number.isFinite(Date.parse(draft.at)) || Date.parse(draft.at) <= Date.now())) return 'Choose a future date and time.'
    if ((draft.kind === 'daily' || draft.kind === 'weekly') && draft.time === '') return 'Choose a time.'
    if (draft.kind === 'weekly' && draft.weekdays.length === 0) return 'Choose at least one weekday.'
    if (['daily', 'weekly', 'cron'].includes(draft.kind) && draft.zone.trim() === '') return 'Enter a time zone.'
    if (draft.kind === 'cron' && draft.expression.trim().split(/\s+/).length !== 5) return 'Enter a five-field calendar expression.'
    if (draft.kind === 'rrule' && draft.rule.trim() === '') return 'Enter a calendar rule.'
  }
  return null
}

/**
 * Reapply edited groups to the latest record without writing it.
 * @param draft - retained local changes.
 * @param latest - new authoritative CAS baseline.
 * @returns a draft ready for explicit review.
 */
export function reviewDraft(draft: Draft, latest: Task): Draft {
  const next = createDraft(latest)
  return { ...next,
    ...(changed(draft, ['title']) ? { title: draft.title } : {}),
    ...(changed(draft, ['prompt']) ? { prompt: draft.prompt } : {}),
    ...(changed(draft, TIMING_FIELDS) ? Object.fromEntries(TIMING_FIELDS.map(key => [key, draft[key]])) : {}),
    ...(changed(draft, TARGET_FIELDS) ? Object.fromEntries(TARGET_FIELDS.map(key => [key, draft[key]])) : {}),
  }
}
