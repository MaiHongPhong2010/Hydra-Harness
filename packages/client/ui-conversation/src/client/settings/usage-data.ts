/** Select durable session usage without retaining chats or assigning activity to list edits. */
import type { SessionListState, SessionSummary } from '@hydraharness/harness-client-runtime/client'
import type {} from '@hydraharness/harness-token-meter/client'

interface Counts {
  inputTokens: number
  outputTokens: number
}

interface Model extends Counts {
  provider: string
  model: string
}

type Source = Pick<SessionSummary, 'cwd' | 'title' | 'projectionValues'>

/** Read only listed sessions. Addressed background rows can also exist in byId.
 * @param list - current session list snapshot.
 * @returns listed rows carrying a model projection.
 */
export function usageSources(list: Pick<SessionListState, 'ids' | 'byId'>): Source[] {
  const rows: Source[] = []
  for (const id of list.ids) {
    const row = list.byId[id]
    if (row?.projectionValues?.modelTokenUsage?.length) rows.push(row)
  }
  return rows
}

/** Skip rerenders on unrelated chat and navigation updates.
 * @param left - previous selection.
 * @param right - new selection.
 * @returns whether all selected projections, titles and directories are unchanged.
 */
export function sameSources(left: readonly Source[], right: readonly Source[]): boolean {
  return left.length === right.length && left.every((row, index) => {
    const other = right[index]
    return other !== undefined && row.cwd === other.cwd && row.title === other.title
      && row.projectionValues?.modelTokenUsage === other.projectionValues?.modelTokenUsage
      && row.projectionValues?.dailyTokenUsage === other.projectionValues?.dailyTokenUsage
  })
}

/** Inclusive calendar bounds. An omitted range includes undated usage. */
export interface UsageRange {
  from: string
  to: string
}

/** Calculate a calendar date without changing the Host's day for a time zone or DST offset.
 * @param day - ISO calendar day.
 * @param delta - signed number of calendar days.
 * @returns another ISO calendar day.
 */
export function shiftDay(day: string, delta: number): string {
  const date = new Date(day)
  date.setUTCDate(date.getUTCDate() + delta)
  return date.toISOString().slice(0, 10)
}

/** Format the local clock as a comparable calendar day.
 * @param date - current application clock.
 * @returns local date in YYYY-MM-DD form.
 */
export function localDay(date: Date): string {
  return [date.getFullYear(), date.getMonth() + 1, date.getDate()].map(n => String(n).padStart(2, '0')).join('-')
}

/** Determine an inclusive calendar month.
 * @param month - YYYY-MM calendar month.
 * @returns first through last day including leap days.
 */
export function monthRange(month: string): UsageRange {
  const from = month + '-01'
  const next = new Date(from)
  next.setUTCMonth(next.getUTCMonth() + 1, 0)
  return { from, to: next.toISOString().slice(0, 10) }
}

/** Total provider-reported tokens.
 * @param counts - observed prompt and completion sizes.
 * @returns input plus output, with cached input and reasoning counted once.
 */
export function tokens(counts: Counts): number {
  return counts.inputTokens + counts.outputTokens
}

interface SessionUsage {
  title: string
  total: number
}

type WorkspaceSessions = [SessionUsage, ...SessionUsage[]]

interface WorkspaceChoice {
  cwd: string
  name: string
  suffix: string
  hint: string
}

interface UsageIndex {
  choices: WorkspaceChoice[]
  years: string[]
  models: (Model & { cwd: string })[]
  daily: (Model & { cwd: string; day: string })[]
}

interface UsageSummary {
  days: Map<string, number>
  totals: Counts
  peakDay: string
  peak: number
  active: number
  longest: number
  current: number
  undated: number
  models: Model[]
  spaces: (WorkspaceChoice & Counts)[]
}

function add(target: Counts, sample: Counts): void {
  target.inputTokens += sample.inputTokens
  target.outputTokens += sample.outputTokens
}

/** Keep workspace labels stable across period filters. Each session contributes one title
 * even when its tokens span multiple models. Equal labels are numbered in path order.
 */
function workspaceChoices(groups: Map<string, WorkspaceSessions>): WorkspaceChoice[] {
  const choices = Array.from(groups, ([cwd, sessions]) => {
    sessions.sort((a, b) => b.total - a.total || a.title.localeCompare(b.title))
    const titles = sessions.map(session => session.title)
    const suffix = titles.length > 1 ? ' +' + (titles.length - 1).toLocaleString() : ''
    const hint = [...titles, cwd].filter(Boolean).join('\n')
    return { cwd, name: sessions[0].title, suffix, hint }
  }).sort((a, b) => a.name.localeCompare(b.name) || a.cwd.localeCompare(b.cwd))
  const seen = new Map<string, number>()
  for (const [index, choice] of choices.entries()) {
    const ordinal = (seen.get(choice.name) ?? 0) + 1
    seen.set(choice.name, ordinal)
    if (ordinal > 1 || choices[index + 1]?.name === choice.name) {
      choice.suffix = ' (' + ordinal.toLocaleString() + ')' + choice.suffix
    }
  }
  return choices
}

/** Group provider data by exact directory, keeping session totals separate from daily details.
 * @param sources - listed sessions with model counts.
 * @param unnamed - label for sessions without a recorded title.
 * @returns workspace choices and normalized usage rows.
 */
export function indexUsage(sources: readonly Source[], unnamed: string): UsageIndex {
  const directories = new Map<string, WorkspaceSessions>()
  const models: UsageIndex['models'] = []
  const daily: UsageIndex['daily'] = []
  const years = new Set<string>()
  for (const row of sources) {
    const cwd = row.cwd ?? ''
    const values = row.projectionValues
    let total = 0
    for (const sample of values?.modelTokenUsage ?? []) {
      const inputTokens = sample.uncachedInputTokens + sample.cacheReadTokens + sample.cacheWriteTokens
      if (inputTokens + sample.outputTokens === 0) continue
      models.push({ cwd, provider: sample.provider, model: sample.model, inputTokens, outputTokens: sample.outputTokens })
      total += inputTokens + sample.outputTokens
    }
    if (total > 0) {
      const session = { title: row.title?.trim() || unnamed, total }
      const sessions = directories.get(cwd)
      if (sessions) sessions.push(session)
      else directories.set(cwd, [session])
    }
    for (const sample of values?.dailyTokenUsage ?? []) {
      if (tokens(sample) === 0) continue
      daily.push({ ...sample, cwd })
      years.add(sample.day.slice(0, 4))
    }
  }
  const choices = workspaceChoices(directories)
  return { choices, years: [...years].sort().reverse(), models, daily }
}

function inRange(day: string, range: UsageRange | undefined): boolean {
  return range === undefined || (day >= range.from && day <= range.to)
}

/** Project the selected workspace and period. Retain the year's activity for navigation.
 * @param index - grouped usage sources.
 * @param cwd - directory filter, or all directories when omitted.
 * @param range - selected period, or all time when omitted.
 * @param today - current ISO day for the active streak.
 * @returns selected metrics, model totals, full workspace distribution and a day index.
 */
export function summarizeUsage(
  index: UsageIndex, cwd: string | undefined, range: UsageRange | undefined, today: string,
): UsageSummary {
  const days = new Map<string, number>()
  for (const row of index.daily) {
    if (cwd === undefined || row.cwd === cwd) days.set(row.day, (days.get(row.day) ?? 0) + tokens(row))
  }
  const totals = { inputTokens: 0, outputTokens: 0 }
  const models = new Map<string, Model>()
  const spaces = new Map<string, WorkspaceChoice & Counts>()
  for (const choice of index.choices) spaces.set(choice.cwd, { ...choice, inputTokens: 0, outputTokens: 0 })
  const rows = range === undefined ? index.models : index.daily.filter(row => inRange(row.day, range))
  for (const row of rows) {
    const space = spaces.get(row.cwd)
    if (space) add(space, row)
    if (cwd !== undefined && cwd !== row.cwd) continue
    const key = JSON.stringify([row.provider, row.model])
    const model = models.get(key) ?? { provider: row.provider, model: row.model, inputTokens: 0, outputTokens: 0 }
    add(model, row)
    models.set(key, model)
    add(totals, row)
  }

  let peak = 0
  let peakDay = ''
  let dated = 0
  let active = 0
  let longest = 0
  let consecutive = 0
  let last = ''
  for (const day of [...days.keys()].sort()) {
    if (!inRange(day, range)) continue
    const value = days.get(day) ?? 0
    dated += value
    active++
    if (value > peak) {
      peak = value
      peakDay = day
    }
    consecutive = last && shiftDay(last, 1) === day ? consecutive + 1 : 1
    longest = Math.max(longest, consecutive)
    last = day
  }
  const current = last === today || last === shiftDay(today, -1) ? consecutive : 0
  return {
    days, totals, peakDay, peak, active, longest, current,
    undated: Math.max(0, tokens(totals) - dated),
    models: [...models.values()].sort((a, b) => tokens(b) - tokens(a)
      || a.model.localeCompare(b.model) || a.provider.localeCompare(b.provider)),
    spaces: [...spaces.values()].filter(row => tokens(row) > 0).sort((a, b) => tokens(b) - tokens(a)),
  }
}
