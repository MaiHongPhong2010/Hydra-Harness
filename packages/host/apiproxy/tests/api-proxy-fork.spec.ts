/** Session-fork boundaries, lineage, and inherited model routing. */

import { describe, expect, it, vi } from 'vitest'
import { Context } from '@hydraharness/cordis'
import AgentRegistry, { agentEvents } from '@hydraharness/harness-agent'
import type { Agent, AgentHandle, CreateAgentOptions } from '@hydraharness/harness-agent'
import { createUserMessage, ReasoningEffortId } from '@hydraharness/harness-llm'
import type { LlmCallConfig } from '@hydraharness/harness-llm'
import SessionStore from '@hydraharness/harness-session'
import type { Session, SessionEvent, SessionHeader, SessionId } from '@hydraharness/harness-session'
import SystemPrompt from '@hydraharness/harness-system-prompt'
import UserQuestionService from '@hydraharness/harness-user-questions'
import type { Workspace } from '@hydraharness/harness-workspace'
import type { RpcRequest } from '@hydraharness/harness-host-apiproxy/api/rpc'
import { RpcId } from '@hydraharness/harness-host-apiproxy/api/rpc'
import { createApiProxy } from '@hydraharness/harness-host-apiproxy'
import { sessionForkRequestSchema } from '../src/api/sessions.schema.ts'

const sid = (id: string): SessionId => id as SessionId

let nextRpc = 1
function request<P>(payload: P): RpcRequest<P> {
  return { rpcId: RpcId(`fork-${String(nextRpc++)}`), payload }
}

async function composed(workspaces: readonly Workspace[] = []): Promise<Context> {
  const ctx = new Context()
  await ctx.plugin(SessionStore)
  await ctx.plugin(SystemPrompt, { persona: '' })
  await ctx.plugin(AgentRegistry)
  await ctx.plugin(UserQuestionService)
  ctx.provide('workspaceRegistry', { list: () => workspaces } as never)
  ctx.agents.setFactory({
    createAgent: async (ownerCtx: Context, options: CreateAgentOptions): Promise<AgentHandle> => {
      const session = ctx.sessions.create(options.sessionId, {
        ...options.seed === undefined ? {} : { seed: [...options.seed] },
        ...options.meta === undefined ? {} : { meta: options.meta },
      })
      const agent = {} as Agent
      const agentCtx = ownerCtx.extend({ agent })
      Object.assign(agent, { id: session.id, session, status: 'idle', ctx: agentCtx })
      await options.setup?.(agentCtx)
      ctx.agents.register(agent)
      return { agent, dispose: () => Promise.resolve() }
    },
    resume: () => Promise.reject(new Error('fork test sources are live')),
  })
  return ctx
}

/** Tail turn appended after the completed ones: left open, or closed as aborted (a stopped turn). */
type Tail = 'none' | 'open' | 'aborted'

function liveAgent(
  ctx: Context,
  id: string,
  turns: number,
  tail: Tail = 'none',
  lineage: { parentSession?: SessionId; origin?: 'subagent' } = {},
): Session {
  const session = ctx.sessions.create(sid(id), { meta: { cwd: '/proj', ...lineage } })
  for (let turn = 1; turn <= turns; turn++) {
    session.append('turn/start', { turn })
    session.append('user/message', createUserMessage({
      content: [{ type: 'text', text: `prompt ${String(turn)}` }],
      source: { kind: 'user' },
    }), { surfaceOp: 'append' })
    session.append('turn/end', { turn, reason: { kind: 'completed' } })
  }
  if (tail !== 'none') {
    session.append('turn/start', { turn: turns + 1 })
    session.append('user/message', createUserMessage({
      content: [{ type: 'text', text: 'open prompt' }],
      source: { kind: 'user' },
    }), { surfaceOp: 'append' })
    if (tail === 'aborted') session.append('turn/end', {
      turn: turns + 1,
      reason: { kind: 'aborted', reason: { kind: 'user' } },
    })
  }
  ctx.agents.register({ id: session.id, session, status: 'idle', ctx } as Agent)
  return session
}

const api = (ctx: Context) => createApiProxy(ctx, {
  defaultModelSelection: () => ({ provider: 'default-provider', model: 'default-model' }),
  cwd: '/tmp',
})

describe('sessions.fork', () => {
  it('rejects a requested Git worktree before creating a Node child', async () => {
    const ctx = await composed()
    const source = liveAgent(ctx, 'source-worktree', 1)
    const original = [...source.events]
    const create = vi.spyOn(ctx.agents, 'create')
    const response = await api(ctx).sessions.fork(request({ sessionId: source.id, worktree: true }))
    expect(response.result).toMatchObject({ ok: false, error: {
      code: 'fork-unavailable', details: { sessionId: source.id },
      message: 'Git worktree forks require the native Rust Host.',
    } })
    expect(create).not.toHaveBeenCalled()
    expect(source.events).toEqual(original)
    await ctx.fiber.dispose()
  })

  it('forks an explicit current-workspace request into the source workspace', async () => {
    const ids: SessionId[] = []
    const attachSession = vi.fn<(sessionId: SessionId) => Promise<void>>().mockResolvedValue(undefined)
    const ctx = await composed([{ sessionIds: ids, attachSession } as unknown as Workspace])
    const source = liveAgent(ctx, 'source-current-workspace', 1)
    ids.push(source.id)
    const response = await api(ctx).sessions.fork(request({ sessionId: source.id, worktree: false }))
    expect(response.result.ok).toBe(true)
    if (!response.result.ok) throw new Error(response.result.error.message)
    expect(ctx.sessions.get(response.result.value.sessionId)?.header.cwd).toBe('/proj')
    expect(attachSession).toHaveBeenCalledWith(response.result.value.sessionId)
    await ctx.fiber.dispose()
  })

  it('accepts only optional boolean worktree selection at the wire parser', () => {
    for (const worktree of [true, false]) {
      expect(sessionForkRequestSchema.parse({ sessionId: 'source', worktree })).toEqual({ sessionId: 'source', worktree })
    }
    expect(sessionForkRequestSchema.parse({ sessionId: 'source' })).toEqual({ sessionId: 'source' })
    for (const worktree of [null, 'true', 0, 1, {}]) {
      expect(sessionForkRequestSchema.safeParse({ sessionId: 'source', worktree }).success).toBe(false)
    }
  })

  it.each([1, 4])('forks before prompt %s without inheriting that turn or changing the source', async (beforeSeq) => {
    const ctx = await composed()
    const source = liveAgent(ctx, 'source-edit', 2)
    const original = [...source.events]
    const proxy = api(ctx)
    const response = await proxy.sessions.fork(request({ sessionId: source.id, beforeSeq }))
    expect(response.result.ok).toBe(true)
    if (!response.result.ok) throw new Error(response.result.error.message)
    const child = ctx.sessions.get(response.result.value.sessionId)!
    expect(child.events.filter(event => event.type !== 'session/end-seed' && event.type !== 'session/revision'))
      .toEqual(original.slice(0, beforeSeq - 1))
    expect(response.result.value.revision).toMatchObject({
      sessionId: child.id, conversationId: source.id, previousSessionId: source.id,
      turn: beforeSeq === 1 ? 1 : 2,
    })
    const listed = await proxy.sessions.list(request({}))
    expect(listed.result.ok && listed.result.value.items.find(item => item.sessionId === child.id)?.revision)
      .toEqual(response.result.value.revision)
    expect(child.header.parentSession).toBe(source.id)
    expect(source.events).toEqual(original)
    await ctx.fiber.dispose()
  })

  it('can replace the first prompt while its original turn is still running', async () => {
    const ctx = await composed()
    const source = liveAgent(ctx, 'open-edit', 0, 'open')
    const response = await api(ctx).sessions.fork(request({ sessionId: source.id, beforeSeq: 1 }))
    expect(response.result.ok).toBe(true)
    expect(source.events.at(-1)?.type).toBe('user/message')
    await ctx.fiber.dispose()
  })

  it('keeps repeated edits in one conversation while ordinary branches remain independent', async () => {
    const ctx = await composed()
    const source = liveAgent(ctx, 'version-root', 1)
    const proxy = api(ctx)
    const first = await proxy.sessions.fork(request({ sessionId: source.id, beforeSeq: 1 }))
    if (!first.result.ok) throw new Error(first.result.error.message)
    const revised = ctx.sessions.get(first.result.value.sessionId)!
    revised.append('turn/start', { turn: 1 })
    const prompt = revised.append('user/message', createUserMessage({
      content: [{ type: 'text', text: 'revision' }], source: { kind: 'user' },
    }), { surfaceOp: 'append' })
    revised.append('turn/end', { turn: 1, reason: { kind: 'completed' } })
    const next = await proxy.sessions.fork(request({ sessionId: revised.id, beforeSeq: prompt.seq }))
    expect(next.result.ok && next.result.value.revision?.conversationId).toBe(source.id)
    const branch = await proxy.sessions.fork(request({ sessionId: revised.id }))
    if (!branch.result.ok) throw new Error(branch.result.error.message)
    const branchId = branch.result.value.sessionId
    const listed = await proxy.sessions.list(request({}))
    expect(listed.result.ok && listed.result.value.items.find(item => item.sessionId === branchId)?.revision)
      .toBeUndefined()
    await ctx.fiber.dispose()
  })

  it('rejects conflicting, missing, non-user and mid-turn edit anchors', async () => {
    const ctx = await composed()
    const source = liveAgent(ctx, 'invalid-edit', 1, 'open')
    const steer = source.append('user/message', createUserMessage({
      content: [{ type: 'text', text: 'steering' }], source: { kind: 'user' },
    }), { surfaceOp: 'append' })
    const proxy = api(ctx)
    for (const opts of [{ beforeSeq: 0 }, { beforeSeq: 999 }, { beforeSeq: steer.seq }, { beforeSeq: 1, atSeq: 1 }]) {
      const response = await proxy.sessions.fork(request({ sessionId: source.id, ...opts }))
      expect(response.result).toMatchObject({ ok: false, error: { code: 'fork-unavailable' } })
    }
    expect(sessionForkRequestSchema.safeParse({ sessionId: source.id, beforeSeq: 1, atSeq: 1 }).success).toBe(false)
    expect(sessionForkRequestSchema.safeParse({ sessionId: source.id, beforeSeq: 1.5 }).success).toBe(false)
    expect(sessionForkRequestSchema.safeParse({ sessionId: source.id, beforeSeq: 1 }).success).toBe(true)
    await ctx.fiber.dispose()
  })

  it('cuts at the anchored completed turn and records lineage and cwd', async () => {
    const ctx = await composed()
    const source = liveAgent(ctx, 'session-source', 2)
    const response = await api(ctx).sessions.fork(request({ sessionId: source.id, atSeq: 1 }))
    expect(response.result.ok).toBe(true)
    if (!response.result.ok) return
    const child = ctx.sessions.get(response.result.value.sessionId)
    expect(child?.events.map(event => event.type)).toEqual([
      'turn/start', 'user/message', 'turn/end', 'session/end-seed',
    ])
    expect(child?.header.parentSession).toBe(source.id)
    expect(child?.header.cwd).toBe('/proj')
    await ctx.fiber.dispose()
  })

  it('attaches a subagent fork to its nearest workspace-owning ancestor', async () => {
    const accounted: SessionId[] = []
    const attachSession = vi.fn<(sessionId: SessionId) => Promise<void>>()
      .mockResolvedValue(undefined)
    const workspace = {
      sessionIds: accounted,
      attachSession,
    } as unknown as Workspace
    const ctx = await composed([workspace])
    const owner = liveAgent(ctx, 'session-owner', 1)
    accounted.push(owner.id)
    const child = liveAgent(ctx, 'session-child', 1, 'none', {
      parentSession: owner.id,
      origin: 'subagent',
    })
    const grandchild = liveAgent(ctx, 'session-grandchild', 1, 'none', {
      parentSession: child.id,
      origin: 'subagent',
    })
    ctx.provide('sessionQuery', {
      traceSession: vi.fn(() => Promise.resolve({
        target: { header: grandchild.header, live: true, persisted: false },
        ancestors: [
          { header: child.header, live: true, persisted: false },
          { header: owner.header, live: true, persisted: false },
        ],
        descendants: [],
        complete: true,
        root: { header: owner.header, live: true, persisted: false },
      })),
    } as never)

    const response = await api(ctx).sessions.fork(request({ sessionId: grandchild.id }))

    expect(response.result.ok).toBe(true)
    if (!response.result.ok) return
    expect(attachSession).toHaveBeenCalledWith(response.result.value.sessionId)
    expect(ctx.sessions.get(response.result.value.sessionId)?.header).toMatchObject({
      parentSession: grandchild.id,
      cwd: '/proj',
    })
    expect(ctx.sessions.get(response.result.value.sessionId)?.header.origin).toBeUndefined()
    await ctx.fiber.dispose()
  })

  it('forks a persisted subagent without resuming its Agent', async () => {
    const ctx = await composed()
    const sourceId = sid('session-cold-subagent')
    const parentId = sid('session-cold-parent')
    const header: SessionHeader = {
      version: 0,
      id: sourceId,
      createdAt: 1,
      cwd: '/proj',
      parentSession: parentId,
      origin: 'subagent',
    }
    const events = [
      { type: 'turn/start', seq: 0, time: 1, data: { turn: 1, trigger: { kind: 'message', source: { kind: 'user' } } } },
      {
        type: 'user/message',
        seq: 1,
        time: 2,
        data: createUserMessage({ content: [{ type: 'text', text: 'work' }], source: { kind: 'user' } }),
        surfaceOp: 'append',
      },
      { type: 'turn/end', seq: 2, time: 3, data: { turn: 1, reason: { kind: 'completed' } } },
    ] as SessionEvent[]
    ctx.provide('sessionPersistence', {
      list: () => Promise.resolve([header]),
      inspect: () => Promise.resolve({ meta: header, events }),
    } as never)
    ctx.provide('sessionQuery', {
      traceSession: () => Promise.resolve({
        target: { header, live: false, persisted: true },
        ancestors: [],
        descendants: [],
        complete: true,
        root: { header, live: false, persisted: true },
      }),
    } as never)
    const resume = vi.spyOn(ctx.agents, 'resume')

    const response = await api(ctx).sessions.fork(request({ sessionId: sourceId }))

    expect(response.result.ok).toBe(true)
    if (!response.result.ok) return
    expect(resume).not.toHaveBeenCalled()
    expect(ctx.agents.get(sourceId)).toBeUndefined()
    expect(ctx.sessions.get(response.result.value.sessionId)?.header).toMatchObject({
      parentSession: sourceId,
      cwd: '/proj',
    })
    expect(ctx.sessions.get(response.result.value.sessionId)?.header.origin).toBeUndefined()
    await ctx.fiber.dispose()
  })

  it('uses the last completed turn only for omitted and past-end anchors', async () => {
    const ctx = await composed()
    const source = liveAgent(ctx, 'session-tail', 2, 'open')
    const proxy = api(ctx)
    const expectedTypes = [
      'turn/start', 'user/message', 'turn/end',
      'turn/start', 'user/message', 'turn/end',
      'session/end-seed',
    ]
    const omitted = await proxy.sessions.fork(request({ sessionId: source.id }))
    expect(omitted.result.ok).toBe(true)
    if (omitted.result.ok) {
      expect(ctx.sessions.get(omitted.result.value.sessionId)?.events.map(event => event.type))
        .toEqual(expectedTypes)
    }
    const pastEnd = await proxy.sessions.fork(request({ sessionId: source.id, atSeq: 999 }))
    expect(pastEnd.result.ok).toBe(true)
    if (pastEnd.result.ok) {
      expect(ctx.sessions.get(pastEnd.result.value.sessionId)?.events.map(event => event.type))
        .toEqual(expectedTypes)
    }
    await ctx.fiber.dispose()
  })

  it('cuts through an aborted turn: stopped is closed, not open', async () => {
    const ctx = await composed()
    const source = liveAgent(ctx, 'session-aborted', 1, 'aborted')
    // What a stopped message's fork button anchors on: the frozen node sits
    // one event before its turn/end, floored client-side to that event's seq.
    const anchor = (source.events.at(-1)?.seq ?? 0) - 1
    const response = await api(ctx).sessions.fork(request({ sessionId: source.id, atSeq: anchor }))
    expect(response.result.ok).toBe(true)
    if (!response.result.ok) return
    expect(ctx.sessions.get(response.result.value.sessionId)?.events.map(event => event.type)).toEqual([
      'turn/start', 'user/message', 'turn/end',
      'turn/start', 'user/message', 'turn/end',
      'session/end-seed',
    ])
    await ctx.fiber.dispose()
  })

  it('rejects an in-log anchor whose turn is still open', async () => {
    const ctx = await composed()
    const source = liveAgent(ctx, 'session-open', 1, 'open')
    const anchor = source.events.at(-1)?.seq ?? 0
    const response = await api(ctx).sessions.fork(request({ sessionId: source.id, atSeq: anchor }))
    expect(response.result).toMatchObject({
      ok: false,
      error: { code: 'fork-unavailable', details: { sessionId: source.id } },
    })
    if (!response.result.ok) expect(response.result.error.message).toMatch(/has not completed/)
    await ctx.fiber.dispose()
  })

  it('installs the latest logged model selection before the child can run', async () => {
    const ctx = await composed()
    const source = liveAgent(ctx, 'session-routed', 1)
    source.append('request/header', {
      header: {
        config: {
          provider: 'inherited-provider',
          model: 'inherited-model',
          reasoningEffort: ReasoningEffortId('high'),
        },
      },
      reason: 'initial',
    })
    const response = await api(ctx).sessions.fork(request({ sessionId: source.id }))
    expect(response.result.ok).toBe(true)
    if (!response.result.ok) return
    const child = ctx.agents.get(response.result.value.sessionId)
    if (child === undefined) throw new Error('fork did not publish the child agent')
    const assembly = await child.ctx.systemPrompt.assemble()
    expect(assembly.variables).toMatchObject({
      provider: 'inherited-provider',
      model: 'inherited-model',
    })
    const fallback: LlmCallConfig = { provider: 'default-provider', model: 'default-model' }
    await expect(agentEvents(child.ctx, child).waterfall(
      'agent/request', { turn: 1, step: 0, signal: new AbortController().signal }, () => Promise.resolve(fallback),
    )).resolves.toMatchObject({
      provider: 'inherited-provider',
      model: 'inherited-model',
      reasoningEffort: 'high',
    })
    await ctx.fiber.dispose()
  })
})
