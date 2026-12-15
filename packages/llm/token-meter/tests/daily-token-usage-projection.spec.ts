import { afterEach, describe, expect, it, vi } from 'vitest'
import { Context } from '@hydraharness/cordis'
import { createMessage } from '@hydraharness/harness-llm'
import type { TokenUsage } from '@hydraharness/harness-llm'
import SessionStore, { ORIGINAL_SESSION_VERSION, SessionVersionId } from '@hydraharness/harness-session'
import type { Session } from '@hydraharness/harness-session'
import SessionProjectionRegistry from '@hydraharness/harness-session-projection'
import TokenMeter from '@hydraharness/harness-token-meter'
import type { DailyTokenUsageProjection } from '@hydraharness/harness-token-meter/client'

afterEach(() => { vi.restoreAllMocks() })

async function harness() {
  const ctx = new Context()
  await ctx.plugin(SessionStore)
  await ctx.plugin(SessionProjectionRegistry)
  const meter = await ctx.plugin(TokenMeter)
  return { ctx, session: ctx.sessions.create(), meter }
}

function route(session: Session, provider = 'fixture', model = 'model-a'): void {
  session.append('request/header', { header: { config: { provider, model } }, reason: 'initial' })
}

function sample(session: Session, usage: TokenUsage, turn = 1, step = 1): number {
  return session.append('assistant/chunk', { turn, step, chunk: { type: 'usage', usage } }).seq
}

function final(session: Session, usage: TokenUsage, sources: number[], turn = 1, step = 1): void {
  session.append('assistant/message', { turn, step, usage,
    message: createMessage({ role: 'assistant', content: [], source: { kind: 'model', provider: 'fixture', model: 'model-a' } }),
  }, { surfaceOp: 'append', sourceEventSeqs: sources })
}

function daily(ctx: Context, session: Session): DailyTokenUsageProjection {
  const value = ctx.sessionProjections.snapshot(session).values.dailyTokenUsage
  if (value === undefined) throw new Error('dailyTokenUsage is not registered')
  return value
}

describe('dailyTokenUsage session projection', () => {
  it('uses provider usage only and keeps unrelated later session activity off the usage date', async () => {
    const { ctx, session } = await harness()
    try {
      const now = vi.spyOn(Date, 'now').mockReturnValue(new Date(2026, 0, 3, 12).getTime())
      expect(daily(ctx, session)).toEqual([])
      sample(session, { inputTokens: 999, outputTokens: 999 })
      expect(daily(ctx, session)).toEqual([])
      route(session)
      sample(session, { inputTokens: 10, outputTokens: 5, cacheReadTokens: 7, cacheWriteTokens: 3, reasoningTokens: 4 })
      expect(daily(ctx, session)).toEqual([{ day: '2026-01-03', provider: 'fixture', model: 'model-a', inputTokens: 20, outputTokens: 5 }])
      now.mockReturnValue(new Date(2026, 1, 4, 12).getTime())
      session.append('todo/write', { todos: [] })
      expect(daily(ctx, session)[0]?.day).toBe('2026-01-03')
    } finally { await ctx.fiber.dispose() }
  })

  it('replaces a same-step sample at midnight and moves its complete usage to the final route and local day', async () => {
    const { ctx, session } = await harness()
    try {
      const now = vi.spyOn(Date, 'now').mockReturnValue(new Date(2026, 11, 31, 23, 59, 59).getTime())
      route(session)
      const first = sample(session, { inputTokens: 10, outputTokens: 2, cacheReadTokens: 3 })
      expect(daily(ctx, session)[0]?.day).toBe('2026-12-31')
      now.mockReturnValue(new Date(2027, 0, 1, 0, 0, 1).getTime())
      route(session, 'other-provider', 'same-model')
      final(session, { inputTokens: 12, outputTokens: 4, cacheReadTokens: 5, cacheWriteTokens: 1 }, [first])
      expect(daily(ctx, session)).toEqual([
        { day: '2027-01-01', provider: 'other-provider', model: 'same-model', inputTokens: 18, outputTokens: 4 },
      ])
      expect(ctx.sessionProjections.snapshot(session).values.modelTokenUsage).toEqual([
        { provider: 'other-provider', model: 'same-model', uncachedInputTokens: 12, cacheReadTokens: 5, cacheWriteTokens: 1, outputTokens: 4 },
      ])
    } finally { await ctx.fiber.dispose() }
  })

  it('accumulates steps by day and provider while identical final samples do not emit another usage change', async () => {
    const { ctx, session } = await harness()
    try {
      const now = vi.spyOn(Date, 'now').mockReturnValue(new Date(2026, 5, 2, 12).getTime())
      route(session)
      const first = sample(session, { inputTokens: 2, outputTokens: 1 })
      const changed: string[] = []
      ctx.sessionProjections.onChanged((_session, key) => { changed.push(key) })
      final(session, { inputTokens: 2, outputTokens: 1 }, [first])
      expect(changed).not.toContain('dailyTokenUsage')
      sample(session, { inputTokens: 5, outputTokens: 3, reasoningTokens: 2 }, 1, 2)
      route(session, 'another', 'model-a')
      sample(session, { inputTokens: 7, outputTokens: 2 }, 1, 3)
      now.mockReturnValue(new Date(2026, 5, 1, 12).getTime())
      sample(session, { inputTokens: 9, outputTokens: 4 }, 2, 1)
      expect(daily(ctx, session)).toEqual([
        { day: '2026-06-01', provider: 'another', model: 'model-a', inputTokens: 9, outputTokens: 4 },
        { day: '2026-06-02', provider: 'another', model: 'model-a', inputTokens: 7, outputTokens: 2 },
        { day: '2026-06-02', provider: 'fixture', model: 'model-a', inputTokens: 7, outputTokens: 4 },
      ])
    } finally { await ctx.fiber.dispose() }
  })

  it('retains usage from unsuccessful calls and removes a corrected zero contribution', async () => {
    const { ctx, session } = await harness()
    try {
      vi.spyOn(Date, 'now').mockReturnValue(new Date(2026, 5, 2, 12).getTime())
      route(session)
      const first = sample(session, { inputTokens: 3, outputTokens: 1 })
      session.append('step/end', { turn: 1, step: 1 })
      expect(daily(ctx, session)[0]).toMatchObject({ inputTokens: 3, outputTokens: 1 })
      final(session, { inputTokens: 0, outputTokens: 0 }, [first])
      expect(daily(ctx, session)).toEqual([])
    } finally { await ctx.fiber.dispose() }
  })

  it('backfills a checkpoint without the new key and resumes replacement from its saved state', async () => {
    const { ctx, session } = await harness()
    try {
      const now = vi.spyOn(Date, 'now').mockReturnValue(new Date(2026, 5, 2, 23, 59).getTime())
      route(session)
      const source = sample(session, { inputTokens: 3, outputTokens: 1, cacheReadTokens: 2 })
      const checkpoint = JSON.parse(JSON.stringify(
        ctx.sessionProjections.checkpoint(session),
      )) as ReturnType<typeof ctx.sessionProjections.checkpoint>
      const legacy = { ...checkpoint }
      delete legacy.dailyTokenUsage
      expect(ctx.sessionProjections.viewCheckpoint(legacy).dailyTokenUsage).toBeUndefined()
      expect(ctx.sessionProjections.checkpointHasCurrentViews(legacy)).toBe(false)
      expect(ctx.sessionProjections.restoreFloor(legacy)).toBe(0)
      const backfilled = ctx.sessionProjections.restore(legacy, session.events, 0)
      expect(backfilled.snapshot.values.dailyTokenUsage).toEqual(daily(ctx, session))
      expect(ctx.sessionProjections.checkpointHasCurrentViews(backfilled.checkpoint)).toBe(true)
      const floor = ctx.sessionProjections.restoreFloor(checkpoint)
      if (floor === undefined) throw new Error('missing restore floor')
      now.mockReturnValue(new Date(2026, 5, 3, 0, 1).getTime())
      final(session, { inputTokens: 4, outputTokens: 2, cacheWriteTokens: 3 }, [source])
      const resumed = ctx.sessionProjections.restore(checkpoint, session.events.slice(floor), floor)
      expect(resumed.snapshot.values.dailyTokenUsage).toEqual([
        { day: '2026-06-03', provider: 'fixture', model: 'model-a', inputTokens: 7, outputTokens: 2 },
      ])
      expect(resumed.snapshot.values.dailyTokenUsage).toEqual(daily(ctx, session))
    } finally { await ctx.fiber.dispose() }
  })

  it('keeps billed history across versions and counts regenerated step identities separately', async () => {
    const { ctx, session } = await harness()
    try {
      vi.spyOn(Date, 'now').mockReturnValue(new Date(2026, 5, 2, 12).getTime())
      route(session)
      const boundary = session.seq
      const original = sample(session, { inputTokens: 3, outputTokens: 1 })
      final(session, { inputTokens: 3, outputTokens: 1 }, [original])
      session.append('session/version', { versionId: SessionVersionId('daily-regenerated'), parentVersionId: ORIGINAL_SESSION_VERSION, beforeSeq: boundary })
      sample(session, { inputTokens: 5, outputTokens: 2 })
      session.append('session/version-selected', { versionId: ORIGINAL_SESSION_VERSION })
      expect(daily(ctx, session)).toEqual([
        { day: '2026-06-02', provider: 'fixture', model: 'model-a', inputTokens: 8, outputTokens: 3 },
      ])
      expect(ctx.sessionProjections.restore({}, session.events, 0).snapshot.values.dailyTokenUsage).toEqual(daily(ctx, session))
    } finally { await ctx.fiber.dispose() }
  })

  it('registers and removes the daily projection with its owner', async () => {
    const { ctx, session, meter } = await harness()
    expect(daily(ctx, session)).toEqual([])
    await meter.dispose()
    expect(ctx.sessionProjections.snapshot(session).values.dailyTokenUsage).toBeUndefined()
    await ctx.plugin(TokenMeter)
    expect(daily(ctx, session)).toEqual([])
    await ctx.fiber.dispose()
  })
})
