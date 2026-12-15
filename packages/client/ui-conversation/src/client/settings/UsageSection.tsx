/** Settings dashboard for provider-reported usage by workspace, calendar day and model. */
import { useEffect, useMemo, useState, type CSSProperties } from 'react'
import type { InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import { Button } from '@hydraharness/harness-client-ui-primitives'
import { UsageActivity } from './UsageActivity.tsx'
import { indexUsage, localDay, monthRange, sameSources, summarizeUsage, tokens, usageSources, type UsageRange } from './usage-data.ts'
import css from './UsageSection.module.css'

/** Registration-side face for refreshing cold session projections. */
export interface UsageSectionInjected {
  /** Pull the latest session list from the connected Host. */
  refresh: () => Promise<void>
}

export type UsageSectionProps =
  PropsRuntime<'settings.section'>
  & PropsLocale<'conversation'>
  & InjectFace<UsageSectionInjected>

const compact = new Intl.NumberFormat(undefined, { notation: 'compact', maximumFractionDigits: 1 })
const percentage = new Intl.NumberFormat(undefined, { style: 'percent', maximumFractionDigits: 1 })
const presets = ['today', 'month', 'year', 'all'] as const
type Period = typeof presets[number] | (UsageRange & { label: string })

function yearRange(year: string): UsageRange {
  return { from: year + '-01-01', to: year + '-12-31' }
}

function bounds(period: Period, today: string): UsageRange | undefined {
  switch (period) {
    case 'today': return { from: today, to: today }
    case 'month': return monthRange(today.slice(0, 7))
    case 'year': return yearRange(today.slice(0, 4))
    case 'all': return undefined
    default: return period
  }
}

function todayKey(): string {
  return localDay(new Date())
}

const firstPage = 5

/** Render exact usage and an interactive activity calendar for the listed sessions.
 * @param props - session selector, refresh capability and conversation dictionary.
 * @returns the Usage settings section.
 */
export function UsageSection({ useSessions, refresh, t }: UsageSectionProps) {
  const phase = useSessions(state => state.phase)
  const sources = useSessions(usageSources, sameSources)
  const [today, setToday] = useState(todayKey)
  const [period, setPeriod] = useState<Period>('all')
  const [directory, setDirectory] = useState<string>()
  const [expanded, setExpanded] = useState(false)
  const [failed, setFailed] = useState(false)
  const [attempt, setAttempt] = useState(0)
  useEffect(() => {
    let mounted = true
    void refresh().catch(() => { if (mounted) setFailed(true) })
    return () => { mounted = false }
  }, [refresh, attempt])
  useEffect(() => {
    const midnight = new Date()
    midnight.setHours(24, 0, 0, 0)
    const handle = window.setTimeout(() => { setToday(todayKey()) }, midnight.getTime() - Date.now())
    return () => { window.clearTimeout(handle) }
  }, [today])

  const unnamed = t('settings.usage.unnamed')
  const index = useMemo(() => indexUsage(sources, unnamed), [sources, unnamed])
  const cwd = index.choices.some(choice => choice.cwd === directory) ? directory : undefined
  const range = useMemo(() => bounds(period, today), [period, today])
  const usage = useMemo(() => summarizeUsage(index, cwd, range, today), [index, cwd, range, today])
  const year = (range?.from ?? index.years[0] ?? today).slice(0, 4)
  const years = [...new Set([year, ...index.years, today.slice(0, 4)])].sort().reverse()
  const filtered = cwd !== undefined || range !== undefined
  const allSpaces = usage.spaces.reduce((sum, space) => sum + tokens(space), 0)
  const activeSpace = usage.spaces.findIndex(row => row.cwd === cwd)
  const showAll = expanded || activeSpace >= firstPage
  const value = (count: number) => t('settings.usage.value', { count: count.toLocaleString() })
  const streak = (length: number) => length === 1 ? t('settings.usage.oneDay') : t('settings.usage.days', { count: length.toLocaleString() })
  const total = tokens(usage.totals)
  const hasDates = usage.days.size > 0
  const metrics = [
    { label: t('settings.usage.totalTokens'), amount: compact.format(total), hint: value(total) },
    {
      label: t('settings.usage.peakDay'), amount: usage.peak ? compact.format(usage.peak) : '–',
      hint: usage.peakDay && usage.peakDay + ' · ' + value(usage.peak),
    },
    { label: t('settings.usage.active'), amount: hasDates ? usage.active.toLocaleString() : '–' },
    { label: t('settings.usage.longest'), amount: hasDates ? streak(usage.longest) : '–' },
    { label: t('settings.usage.current'), amount: hasDates ? streak(usage.current) : '–' },
  ]

  return (
    <section className={css.section} aria-labelledby="settings-usage-title">
      <header className={css.heading}>
        <div>
          <h2 id="settings-usage-title" className={css.title}>{t('settings.usage.title')}</h2>
          <p className={css.description}>{t('settings.usage.description')}</p>
        </div>
        {index.choices.length > 0 && (
          <div className={css.filters}>
            <label>{t('settings.usage.space')}
              <select aria-label={t('settings.usage.space')} data-hydra-control="field" value={cwd ?? '*'}
                onChange={(event) => { setDirectory(event.target.value === '*' ? undefined : event.target.value) }}>
                <option value="*">{t('settings.usage.allSpaces')}</option>
                {index.choices.map(choice => (
                  <option key={choice.cwd} value={choice.cwd} title={choice.hint}>{choice.name}{choice.suffix}</option>
                ))}
              </select>
            </label>
            <label>{t('settings.usage.period')}
              <select aria-label={t('settings.usage.period')} data-hydra-control="field"
                value={typeof period === 'string' ? period : 'custom'}
                onChange={(event) => {
                  const preset = presets.find(key => key === event.target.value)
                  if (preset) setPeriod(preset)
                }}>
                {presets.map(key => <option key={key} value={key}>{t(`settings.usage.${key}`)}</option>)}
                {typeof period === 'object' && <option value="custom">{period.label}</option>}
              </select>
            </label>
          </div>
        )}
      </header>
      {failed && (
        <div role="alert" className={css.error}>
          {t('settings.usage.refreshFailed')}
          <Button size="sm" variant="outline" onClick={() => {
            setFailed(false)
            setAttempt(n => n + 1)
          }}>{t('settings.usage.retry')}</Button>
        </div>
      )}
      {phase === 'pending'
        ? !failed && <p className={css.empty}>{t('settings.usage.loading')}</p>
        : index.models.length === 0
          ? !failed && <p className={css.empty}>{t('settings.usage.empty')}</p>
          : (
            <>
              <dl className={css.metrics}>
                {metrics.map(metric => (
                  <div key={metric.label} title={metric.hint}>
                    <dt>{metric.label}</dt>
                    <dd>{metric.amount}</dd>
                  </div>
                ))}
              </dl>
              {hasDates && (
                <UsageActivity days={usage.days} year={year} years={years} today={today} selected={range} t={t}
                  changeYear={(next) => { setPeriod({ ...yearRange(next), label: next }) }}
                  select={(next, label) => {
                    const matches = range?.from === next.from && range.to === next.to
                    setPeriod(matches ? 'all' : { from: next.from, to: next.to, label })
                  }}
                />
              )}
              {(filtered || usage.undated > 0) && (
                <div className={css.notice}>
                  {usage.undated > 0 && <span>{t('settings.usage.undated', { count: usage.undated.toLocaleString() })}</span>}
                  {total === 0 && <span role="status">{t('settings.usage.noMatches')}</span>}
                  {filtered && <Button size="sm" variant="outline" onClick={() => {
                    setDirectory(undefined)
                    setPeriod('all')
                  }}>{t('settings.usage.clear')}</Button>}
                </div>
              )}
              {allSpaces > 0 && (
                <section aria-labelledby="usage-workspaces-title" className={css.distribution}>
                  <div className={css.heading}>
                    <h3 id="usage-workspaces-title">{t('settings.usage.spaces')}</h3>
                    <span>{value(allSpaces)}</span>
                  </div>
                  {usage.spaces.slice(0, showAll ? undefined : firstPage).map((space) => {
                    const count = tokens(space)
                    const share = count / allSpaces
                    return (
                      <button className={css.workspace} key={space.cwd} type="button" title={space.hint}
                        data-usage-workspace={space.cwd} aria-pressed={space.cwd === cwd}
                        onClick={() => { setDirectory(cwd === space.cwd ? undefined : space.cwd) }}>
                        <span className={css.workspaceName}>
                          <span>{space.name}</span>{space.suffix}
                        </span>
                        <span className={css.track} aria-hidden="true">
                          <span style={{ '--share': `${share * 100}%` } as CSSProperties} />
                        </span>
                        <span className={css.number}>{count.toLocaleString()}</span>
                        <span className={css.share}>{percentage.format(share)}</span>
                      </button>
                    )
                  })}
                  {usage.spaces.length > firstPage && activeSpace < firstPage && (
                    <Button size="sm" onClick={() => { setExpanded(!expanded) }}>
                      {expanded ? t('settings.usage.showLess') : t('settings.usage.showAll', { count: usage.spaces.length })}
                    </Button>
                  )}
                </section>
              )}
              {usage.models.length > 0 && (
                <section aria-labelledby="usage-models-title">
                  <h3 id="usage-models-title">{t('settings.usage.models')}</h3>
                  <div className={css.tableFrame}>
                    <table className={css.table} aria-labelledby="usage-models-title">
                      <thead>
                        <tr>
                          <th scope="col">{t('settings.usage.model')}</th>
                          <th scope="col">{t('settings.usage.input')}</th>
                          <th scope="col">{t('settings.usage.output')}</th>
                          <th scope="col">{t('settings.usage.total')}</th>
                        </tr>
                      </thead>
                      <tbody>
                        {usage.models.map(row => (
                          <tr key={JSON.stringify([row.provider, row.model])}>
                            <td>
                              <span className={css.model}>{row.model}</span>
                              <span className={css.provider}>{row.provider}</span>
                            </td>
                            <td>{row.inputTokens.toLocaleString()}</td>
                            <td>{row.outputTokens.toLocaleString()}</td>
                            <td>{tokens(row).toLocaleString()}</td>
                          </tr>
                        ))}
                      </tbody>
                      {usage.models.length > 1 && (
                        <tfoot>
                          <tr>
                            <th scope="row">{t('settings.usage.total')}</th>
                            <td>{usage.totals.inputTokens.toLocaleString()}</td>
                            <td>{usage.totals.outputTokens.toLocaleString()}</td>
                            <td>{total.toLocaleString()}</td>
                          </tr>
                        </tfoot>
                      )}
                    </table>
                  </div>
                </section>
              )}
            </>
          )}
    </section>
  )
}
