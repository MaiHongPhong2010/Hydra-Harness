import { describe, expect, it } from 'vitest'
import type { SessionId, SessionListState, SessionSummary } from '@hydraharness/harness-client-runtime/client'
import type {
  DailyTokenUsageProjectionEntry, ModelTokenUsageProjectionEntry,
} from '@hydraharness/harness-token-meter/client'
import {
  indexUsage, localDay, monthRange, sameSources, shiftDay, summarizeUsage, tokens, usageSources,
} from '../src/client/settings/usage-data.ts'

type Source = ReturnType<typeof usageSources>[number]

function model(provider = 'provider-a', name = 'shared', input = 10, output = 5): ModelTokenUsageProjectionEntry {
  return { provider, model: name, uncachedInputTokens: input, cacheReadTokens: 0, cacheWriteTokens: 0, outputTokens: output }
}

function daily(day: string, input: number, output = 0, provider = 'provider-a', name = 'shared'): DailyTokenUsageProjectionEntry {
  return { day, provider, model: name, inputTokens: input, outputTokens: output }
}

function source(
  cwd: string | undefined,
  models: readonly ModelTokenUsageProjectionEntry[],
  days: readonly DailyTokenUsageProjectionEntry[] = [],
): Source {
  return { ...(cwd === undefined ? {} : { cwd }), projectionValues: { modelTokenUsage: models, dailyTokenUsage: days } }
}

function summary(id: SessionId, usage: Source = {}): SessionSummary {
  return { id, displayTitle: id, running: false, blank: false, updatedAt: Date.UTC(2025, 11, 31), ...usage }
}

describe('usage calendar dates', () => {
  it.each([
    ['2024-02-28', 1, '2024-02-29'],
    ['2024-02-29', 1, '2024-03-01'],
    ['2025-03-01', -1, '2025-02-28'],
    ['2024-12-31', 1, '2025-01-01'],
    ['2025-01-01', -1, '2024-12-31'],
  ] as const)('shifts %s by %s calendar days', (day, offset, expected) => {
    expect(shiftDay(day, offset)).toBe(expected)
  })

  it.each([
    ['2024-02', '2024-02-29'],
    ['2025-02', '2025-02-28'],
    ['2025-12', '2025-12-31'],
    ['2026-01', '2026-01-31'],
  ])('includes the last calendar day of %s', (month, last) => {
    expect(monthRange(month)).toEqual({ from: `${month}-01`, to: last })
  })

  it('formats the supplied local calendar clock with padded month and day', () => {
    expect(localDay(new Date(2025, 0, 2, 23, 59))).toBe('2025-01-02')
    expect(localDay(new Date(2024, 11, 31, 0, 1))).toBe('2024-12-31')
  })
})

describe('usage source selection', () => {
  it('reads listed model projections in list order and excludes addressed background rows', () => {
    const first = 'listed-first' as SessionId
    const second = 'listed-second' as SessionId
    const empty = 'empty-models' as SessionId
    const missing = 'missing-row' as SessionId
    const background = 'background' as SessionId
    const rowA = summary(first, source('/one', [model()]))
    const rowB = summary(second, source('/two', [model('provider-b')]))
    const list: Pick<SessionListState, 'ids' | 'byId'> = {
      ids: [second, empty, missing, first],
      byId: {
        [first]: rowA, [second]: rowB,
        [empty]: summary(empty, source('/empty', [], [daily('2025-01-01', 10)])),
        [background]: summary(background, source('/background', [model()])),
      },
    }
    expect(usageSources(list)).toEqual([rowB, rowA])
    expect(usageSources({ ids: [], byId: list.byId })).toEqual([])
  })

  it('tracks titles, projection references and directories while ignoring unrelated session updates', () => {
    const id = 'listed' as SessionId
    const initial = summary(id, source('/project', [model()], [daily('2025-01-01', 15)]))
    const renamed: SessionSummary = { ...initial, title: 'Renamed', displayTitle: 'Renamed', updatedAt: initial.updatedAt + 1, running: true }
    expect(sameSources([initial], [renamed])).toBe(false)
    const started = { ...initial, running: true, updatedAt: 2 }
    expect(sameSources([initial], [started])).toBe(true)
    expect(sameSources([initial], [{ ...initial, projectionValues: { ...initial.projectionValues } }])).toBe(true)
    expect(sameSources([initial], [{ ...initial, cwd: '/other' }])).toBe(false)
    expect(sameSources([initial], [{ ...initial, projectionValues: {
      ...initial.projectionValues, modelTokenUsage: [...initial.projectionValues?.modelTokenUsage ?? []],
    } }])).toBe(false)
    expect(sameSources([initial], [{ ...initial, projectionValues: {
      ...initial.projectionValues, dailyTokenUsage: [...initial.projectionValues?.dailyTokenUsage ?? []],
    } }])).toBe(false)
    expect(sameSources([initial], [])).toBe(false)
    expect(sameSources([], [])).toBe(true)
    expect(sameSources([{}], [{}])).toBe(true)
    const other = { ...initial, cwd: '/other' }
    expect(sameSources([initial, other], [other, initial])).toBe(false)
  })
})

describe('usage totals and workspace indexing', () => {
  it('counts uncached input, both cache buckets, and complete output once', () => {
    const cached: ModelTokenUsageProjectionEntry = {
      provider: 'provider-a', model: 'shared', uncachedInputTokens: 10,
      cacheReadTokens: 20, cacheWriteTokens: 30, outputTokens: 40,
    }
    const index = indexUsage([source('/project', [cached], [daily('2025-01-01', 60, 40)])], 'Unknown folder')
    const result = summarizeUsage(index, undefined, undefined, '2025-01-01')
    expect(result.totals).toEqual({ inputTokens: 60, outputTokens: 40 })
    expect(tokens(result.totals)).toBe(100)
    expect(result.days.get('2025-01-01')).toBe(100)
    expect(result.undated).toBe(0)
  })

  it('combines the same provider route across sessions while keeping equal model IDs from different providers separate', () => {
    const index = indexUsage([
      source('/project', [model('provider-a', 'shared', 10, 5), model('provider-b', 'shared', 10, 5)]),
      source('/project', [model('provider-a', 'shared', 20, 10)]),
    ], 'Unknown folder')
    const result = summarizeUsage(index, undefined, undefined, '2025-01-01')
    expect(result.models).toEqual([
      { provider: 'provider-a', model: 'shared', inputTokens: 30, outputTokens: 15 },
      { provider: 'provider-b', model: 'shared', inputTokens: 10, outputTokens: 5 },
    ])
    expect(result.totals).toEqual({ inputTokens: 40, outputTokens: 20 })
  })

  it('keeps equal session names selectable across folders without exposing generated names as labels', () => {
    const paths = ['C:\\two\\chat-abc', 'C:\\one\\chat-abc']
    const index = indexUsage([
      ...paths.map(cwd => ({ ...source(cwd, [model()]), title: 'Fix review' })),
      { ...source(undefined, [model()]), title: 'Notes' }, source('', [model()]),
      { ...source('/tasks/chat-abc', [model()]), title: '   ' },
      source('/unused', [model('provider-a', 'shared', 0, 0)]),
    ], 'Untitled session')
    expect(index.choices.map(choice => [choice.cwd, choice.name + choice.suffix])).toEqual([
      [paths[1], 'Fix review (1)'], [paths[0], 'Fix review (2)'],
      ['', 'Notes +1'], ['/tasks/chat-abc', 'Untitled session'],
    ])
    expect(summarizeUsage(index, '', undefined, '2025-01-01').totals).toEqual({ inputTokens: 20, outputTokens: 10 })
    expect(summarizeUsage(index, paths[0], undefined, '2025-01-01').totals).toEqual({ inputTokens: 10, outputTokens: 5 })
    expect(summarizeUsage(index, 'c:\\one\\chat-abc', undefined, '2025-01-01').totals).toEqual({ inputTokens: 0, outputTokens: 0 })
  })

  it('names a shared workspace after the largest session and counts each session once across models', () => {
    const index = indexUsage([
      { ...source('/shared', [model('a', 'one', 16)]), title: 'Review' },
      { ...source('/shared', [model('a'), model('b')]), title: 'Build' },
      { ...source('/shared', [model('a', 'zero', 0, 0)]), title: 'Empty' },
    ], 'Untitled session')
    expect(index.choices).toEqual([{ cwd: '/shared', name: 'Build', suffix: ' +1', hint: 'Build\nReview\n/shared' }])
    expect(summarizeUsage(index, '/shared', undefined, '2025-01-01').spaces).toEqual([
      { ...index.choices[0], inputTokens: 36, outputTokens: 15 },
    ])
  })

  it('keeps usage without recorded dates undated regardless of session updatedAt', () => {
    const id = 'undated' as SessionId
    const row = summary(id, source('/project', [model('provider-a', 'shared', 60, 40)]))
    const index = indexUsage(usageSources({ ids: [id], byId: { [id]: row } }), 'Unknown folder')
    expect(index.years).toEqual([])
    const all = summarizeUsage(index, undefined, undefined, '2025-12-31')
    expect(all.totals).toEqual({ inputTokens: 60, outputTokens: 40 })
    expect(all).toMatchObject({ undated: 100, active: 0, longest: 0, current: 0, peak: 0, peakDay: '' })
    expect(all.days.size).toBe(0)
    const dated = summarizeUsage(index, undefined, monthRange('2025-12'), '2025-12-31')
    expect(dated.totals).toEqual({ inputTokens: 0, outputTokens: 0 })
    expect(dated.undated).toBe(0)
  })
})

describe('usage periods and activity', () => {
  it('filters inclusive periods and exact directories while retaining workspace distribution and outside-period days', () => {
    const index = indexUsage([
      { ...source('/a', [model('provider-a', 'shared', 70, 30)], [daily('2024-12-31', 20), daily('2025-01-01', 30)]), title: 'First' },
      { ...source('/b', [model('provider-b', 'shared', 150, 50)], [daily('2025-01-01', 70), daily('2025-01-02', 40)]), title: 'Second' },
    ], 'Unknown folder')
    expect(index.years).toEqual(['2025', '2024'])
    const all = summarizeUsage(index, undefined, undefined, '2025-01-02')
    expect(tokens(all.totals)).toBe(300)
    expect(all.undated).toBe(140)
    const selected = summarizeUsage(index, '/a', { from: '2025-01-01', to: '2025-01-01' }, '2025-01-02')
    expect(selected.totals).toEqual({ inputTokens: 30, outputTokens: 0 })
    expect(selected).toMatchObject({ active: 1, peakDay: '2025-01-01', peak: 30, longest: 1, current: 1, undated: 0 })
    expect(selected.days).toEqual(new Map([['2024-12-31', 20], ['2025-01-01', 30]]))
    expect(selected.spaces).toMatchObject([
      { cwd: '/b', name: 'Second', inputTokens: 70, outputTokens: 0 },
      { cwd: '/a', name: 'First', inputTokens: 30, outputTokens: 0 },
    ])
    expect(selected.models).toEqual([{ provider: 'provider-a', model: 'shared', inputTokens: 30, outputTokens: 0 }])
    const missing = summarizeUsage(index, '/missing', undefined, '2025-01-02')
    expect(missing.totals).toEqual({ inputTokens: 0, outputTokens: 0 })
    expect(missing.models).toEqual([])
    expect(missing.days.size).toBe(0)
  })

  it.each([
    ['2024-02-28', '2024-02-29', '2024-03-01'],
    ['2024-12-30', '2024-12-31', '2025-01-01'],
  ])('counts a streak across calendar boundaries from %s', (first, second, third) => {
    const index = indexUsage([source('/project', [model()], [daily(third, 5), daily(first, 5), daily(second, 5)])], 'Unknown folder')
    const result = summarizeUsage(index, undefined, undefined, shiftDay(third, 1))
    expect(result).toMatchObject({ active: 3, longest: 3, current: 3, peak: 5, peakDay: first })
  })

  it.each([['2024-03-05', 1], ['2024-03-06', 1], ['2024-03-07', 0]] as const)('keeps zero-usage gaps out of streaks as of %s', (today, current) => {
    const days = [
      daily('2024-02-27', 11), daily('2024-02-28', 22), daily('2024-02-29', 0),
      daily('2024-03-01', 33), daily('2024-03-02', 44), daily('2024-03-03', 55), daily('2024-03-05', 5),
    ]
    const index = indexUsage([source('/project', [model('provider-a', 'shared', 170, 0)], days)], 'Unknown folder')
    const result = summarizeUsage(index, undefined, undefined, today)
    expect(result).toMatchObject({ active: 6, longest: 3, current, peak: 55, peakDay: '2024-03-03', undated: 0 })
    expect(result.days.has('2024-02-29')).toBe(false)
    expect(result.days.has('2024-03-04')).toBe(false)
    const march = summarizeUsage(index, undefined, { from: '2024-03-01', to: '2024-03-03' }, today)
    expect(march).toMatchObject({ active: 3, longest: 3, current: 0, undated: 0 })
    expect(tokens(march.totals)).toBe(132)
  })

  it('returns empty metrics for no recorded usage', () => {
    const index = indexUsage([], 'Unknown folder')
    expect(index).toEqual({ choices: [], years: [], models: [], daily: [] })
    expect(summarizeUsage(index, undefined, undefined, '2025-01-01')).toEqual({
      days: new Map(), totals: { inputTokens: 0, outputTokens: 0 }, peakDay: '', peak: 0,
      active: 0, longest: 0, current: 0, undated: 0, models: [], spaces: [],
    })
  })
})
