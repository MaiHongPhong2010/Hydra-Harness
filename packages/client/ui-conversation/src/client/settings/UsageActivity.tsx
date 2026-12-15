/** Interactive calendar and time series for one year of recorded token usage. */
import { useEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent } from 'react'
import { Button } from '@hydraharness/harness-client-ui-primitives'
import type { PropsLocale } from '@hydraharness/harness-client-ui-slots'
import { monthRange, shiftDay, type UsageRange } from './usage-data.ts'
import css from './UsageSection.module.css'

const modes = ['daily', 'weekly', 'monthly', 'cumulative'] as const
type Mode = typeof modes[number]
interface Point extends UsageRange {
  value: number
  label: string
}

const month = new Intl.DateTimeFormat(undefined, { month: 'short', timeZone: 'UTC' })
const fullMonth = new Intl.DateTimeFormat(undefined, { month: 'long', year: 'numeric', timeZone: 'UTC' })
const weekday = new Intl.DateTimeFormat(undefined, { weekday: 'short', timeZone: 'UTC' })
const date = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeZone: 'UTC' })

function series(year: string, days: ReadonlyMap<string, number>, mode: Mode) {
  const start = year + '-01-01'
  const end = year + '-12-31'
  const offset = (new Date(start).getUTCDay() + 6) % 7
  const points: Point[] = []
  const months: { name: string; position: number }[] = []
  let total = 0
  let week = 0
  let monthly = 0
  let weekStart = start
  let index = 0
  for (let day = start; day <= end; day = shiftDay(day, 1), index++) {
    const value = days.get(day) ?? 0
    const current = new Date(day)
    const column = Math.floor((index + offset) / 7)
    if (day.endsWith('-01')) months.push({ name: month.format(current), position: column })
    total += value
    monthly += value
    week += value
    if (mode === 'daily') {
      points.push({ from: day, to: day, value, label: date.format(current) })
    } else if (mode === 'weekly') {
      if (current.getUTCDay() === 0 || day === end) {
        const label = date.format(new Date(weekStart)) + ' – ' + date.format(current)
        points.push({ from: weekStart, to: day, label, value: week })
        week = 0
        weekStart = shiftDay(day, 1)
      }
    } else if (shiftDay(day, 1).endsWith('-01')) {
      const label = fullMonth.format(current)
      const range = monthRange(day.slice(0, 7))
      if (mode === 'monthly') {
        points.push({ ...range, label, value: monthly })
      } else {
        points.push({ from: start, to: day, label: year + ' · ' + month.format(new Date(start)) + ' – ' + month.format(current), value: total })
      }
      monthly = 0
    }
  }
  const columns = Math.ceil((index + offset) / 7)
  return { points, months, offset, columns, max: Math.max(0, ...points.map(p => p.value)) }
}

interface ActivityProps extends PropsLocale<'conversation'> {
  days: ReadonlyMap<string, number>
  years: readonly string[]
  year: string
  today: string
  selected: UsageRange | undefined
  changeYear: (year: string) => void
  select: (range: UsageRange, label: string) => void
}

/** Render one keyboard stop for the chart. Arrow keys move by day or week in the calendar.
 * @param props - yearly activity and date filter controls.
 * @returns the chart and exact value for the inspected period.
 */
export function UsageActivity({ days, years, year, today, selected, select, changeYear, t }: ActivityProps) {
  const [mode, setMode] = useState<Mode>('daily')
  const data = useMemo(() => series(year, days, mode), [year, days, mode])
  const { months, offset, columns, max } = data
  const points = mode === 'cumulative' && today.startsWith(year)
    ? data.points.slice(0, Number(today.slice(5, 7))) : data.points
  const calendar = mode === 'daily'
  const byWeek = mode === 'weekly'
  const active = points.findIndex(p => p.from === selected?.from && p.to === selected.to)
  const recent = points.findLastIndex(p => p.value > 0)
  const anchor = active >= 0 ? active : Math.max(0, recent)
  const [hover, setHover] = useState<number>()
  const [focus, setFocus] = useState<number>()
  const inspected = points[hover ?? focus ?? anchor]
  const scroller = useRef<HTMLDivElement>(null)
  const plot = useRef<HTMLDivElement>(null)

  useEffect(() => {
    const container = scroller.current
    if (!container) return
    const center = () => {
      const point = plot.current?.querySelector<HTMLElement>('[tabindex="0"]')
      if (point) container.scrollLeft = point.offsetLeft - container.clientWidth / 2
    }
    center()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(center)
    observer.observe(container)
    return () => { observer.disconnect() }
  }, [mode, year, anchor])

  const move = (event: KeyboardEvent<HTMLButtonElement>, index: number): void => {
    let target: number
    switch (event.key) {
      case 'ArrowLeft': target = index - (calendar ? 7 : 1); break
      case 'ArrowRight': target = index + (calendar ? 7 : 1); break
      case 'ArrowDown': target = index + 1; break
      case 'ArrowUp': target = index - 1; break
      case 'Home': target = 0; break
      case 'End': target = points.length - 1; break
      default: return
    }
    event.preventDefault()
    setHover(undefined)
    plot.current?.querySelectorAll('button')[Math.min(points.length - 1, Math.max(0, target))]?.focus()
  }

  const exact = (point: Point) => t('settings.usage.value', { count: point.value.toLocaleString() })
  return (
    <section className={css.activity} data-usage-activity="" aria-labelledby="usage-activity-title">
      <div className={css.heading}>
        <div className={css.subheading}>
          <h3 id="usage-activity-title">{t('settings.usage.activity')}</h3>
          {years.length > 1 ? (
            <select data-hydra-control="compact" aria-label={t('settings.usage.calendarYear')}
              value={year} onChange={(event) => { changeYear(event.target.value) }}>
              {years.map(value => <option key={value}>{value}</option>)}
            </select>
          ) : <span>{year}</span>}
        </div>
        <div className={css.modes} role="group" aria-label={t('settings.usage.interval')}>
          {modes.map(key => (
            <Button key={key} size="sm" aria-pressed={key === mode}
              onClick={() => { setMode(key) }}>{t(`settings.usage.${key}`)}</Button>
          ))}
        </div>
      </div>
      <div ref={scroller} className={css.scroller}>
        <div className={css.plotArea} data-mode={mode}>
          {calendar && (
            <div className={css.weekdays} aria-hidden="true">
              {[1, 3, 5].map(n => <span key={n}>{weekday.format(new Date(Date.UTC(2024, 0, n)))}</span>)}
            </div>
          )}
          <div className={css.timeline} style={{ '--columns': calendar || byWeek ? columns : 12 } as CSSProperties}>
            <div ref={plot} className={calendar ? css.calendar : css.bars}
              onMouseLeave={() => { setHover(undefined) }} onBlur={() => { setFocus(undefined) }}>
              {calendar && Array.from({ length: offset }, (_, i) => <span key={i} />)}
              {points.map((point, index) => {
                const ratio = max === 0 ? 0 : point.value / max
                const level = ratio === 0 ? 0 : Math.ceil(Math.sqrt(ratio) * 4)
                const future = point.from > today && point.value === 0
                const label = point.label + ' · ' + exact(point)
                return (
                  <button type="button" key={point.to} className={css.point}
                    data-usage-day={calendar ? point.from : undefined}
                    data-usage-month={mode === 'monthly' ? point.from.slice(0, 7) : undefined}
                    data-level={level} data-future={future || undefined}
                    style={calendar ? undefined : { '--height': `${ratio * 100}%` } as CSSProperties}
                    aria-label={label} aria-pressed={index === active}
                    tabIndex={index === (focus ?? anchor) ? 0 : -1}
                    onMouseEnter={() => { setHover(index) }}
                    onFocus={() => { setFocus(index) }} onKeyDown={(event) => { move(event, index) }}
                    onClick={() => { select(point, point.label) }}
                  />
                )
              })}
            </div>
            <div className={css.months} aria-hidden="true">
              {months.map(({ name, position }, i) => (
                <span key={i} style={{ '--start': (calendar || byWeek ? position : i) + 1 } as CSSProperties}>{name}</span>
              ))}
            </div>
          </div>
        </div>
      </div>
      <div className={css.readout}>
        <span>{inspected && <>{inspected.label} <strong>{exact(inspected)}</strong></>}</span>
        {calendar ? (
          <span className={css.legend}>
            {t('settings.usage.less')}
            {[0, 1, 2, 3, 4].map(level => <i key={level} data-level={level} />)}
            {t('settings.usage.more')}
          </span>
        ) : <span>{t('settings.usage.peak', { count: max.toLocaleString() })}</span>}
      </div>
    </section>
  )
}
