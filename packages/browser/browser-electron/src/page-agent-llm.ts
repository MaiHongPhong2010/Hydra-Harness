/** Translate PageAgent's private OpenAI-shaped call into the owning Hydra model route. */

import { BlockAssembler, ReasoningEffortId, createMessage } from '@hydraharness/harness-llm'
import type { GenerateOptions, Message, ToolSchema } from '@hydraharness/harness-llm'
import type { Agent } from '@hydraharness/harness-agent'
import type {} from '@hydraharness/harness-session/types'
import type { PageAgentLlmRequest } from './child.ts'

type JsonRecord = Record<string, unknown>
type PageAgentModel = Pick<GenerateOptions, 'provider' | 'model' | 'reasoningEffort'>

declare module '@hydraharness/harness-session/types' {
  interface SessionEventMap {
    /** Exact normalized model input of an explicit CEF PageAgent step. */
    'browser/page-agent-request': Pick<GenerateOptions, 'provider' | 'model' | 'reasoningEffort' | 'messages' | 'system' | 'tools'> & { tabId: number }
    /** Resolution of a CEF PageAgent navigation question for a specific tab and origin. */
    'browser/page-agent-navigation': { tabId: number; origin: string; outcome: 'allowed-once' | 'denied' | 'cancelled' }
  }
}

function record(value: unknown): JsonRecord | undefined {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? value as JsonRecord
    : undefined
}

function modelOf(value: unknown): PageAgentModel | undefined {
  const { provider, model, reasoningEffort } = record(value) ?? {}
  if (typeof provider !== 'string' || provider.length === 0 || typeof model !== 'string' || model.length === 0) return undefined
  if (reasoningEffort !== undefined && (typeof reasoningEffort !== 'string' || reasoningEffort.length === 0)) return undefined
  return { provider, model, ...reasoningEffort === undefined ? {} : { reasoningEffort: ReasoningEffortId(reasoningEffort) } }
}

/**
 * Capture the model route of the request that started the detached CEF PageAgent.
 * @param owner - Agent that issued the PageAgent start tool call.
 * @returns The provider, model, and exact-model effort to use until the task ends.
 */
export function selectPageAgentModel(owner: Agent): PageAgentModel {
  const model = modelOf(owner.session.requestHeader()?.config ?? owner.options)
  if (model === undefined) throw new Error('PageAgent requires the owning Hydra agent to have a selected provider and model')
  return model
}

function text(value: unknown): string {
  if (typeof value === 'string') return value
  if (Array.isArray(value)) return value.map(text).join('\n')
  const object = record(value)
  if (typeof object?.text === 'string') return object.text
  return JSON.stringify(value ?? '')
}

function messagesOf(value: unknown): { system: string | undefined; messages: Message[] } {
  const system: string[] = []
  const messages: Message[] = []
  for (const raw of Array.isArray(value) ? value : []) {
    const entry = record(raw)
    const content = text(entry?.content)
    if (entry?.role === 'system') {
      system.push(content)
      continue
    }
    messages.push(createMessage({
      role: entry?.role === 'assistant' ? 'assistant' : 'user',
      content: [{ type: 'text', text: content }],
      source: { kind: 'plugin', plugin: 'browser-page-agent' },
    }))
  }
  return { system: system.length === 0 ? undefined : system.join('\n\n'), messages }
}

function toolsOf(value: unknown): ToolSchema[] | undefined {
  const tools: ToolSchema[] = []
  for (const raw of Array.isArray(value) ? value : []) {
    const fn = record(record(raw)?.function)
    if (record(raw)?.type !== 'function' || typeof fn?.name !== 'string' || typeof fn.description !== 'string') continue
    const parameters = record(fn.parameters)
    if (parameters === undefined) continue
    tools.push({ name: fn.name, description: fn.description, parameters })
  }
  return tools.length === 0 ? undefined : tools
}

/**
 * Run one PageAgent planning step through the owning Hydra model selection.
 * @param owner - agent whose provider, model, and model credentials are authoritative.
 * @param pageAgentRequest - model input emitted by the Electron preload or CEF worker.
 * @param options - CEF run cancellation and session logging.
 * @returns an OpenAI-compatible JSON response for the requesting PageAgent loop.
 */
export async function executePageAgentLlm(
  owner: Agent, pageAgentRequest: PageAgentLlmRequest, options: { signal?: AbortSignal; retainRequest?: boolean } = {},
): Promise<JsonRecord> {
  options.signal?.throwIfAborted()
  const model = modelOf(options.retainRequest === true ? pageAgentRequest.modelSelection : owner.options)
  if (model === undefined) {
    throw new Error('PageAgent requires the owning Hydra agent to have a selected provider and model')
  }
  const input = record(pageAgentRequest.request)
  if (input === undefined) throw new Error('PageAgent sent an invalid model request')
  const { system, messages } = messagesOf(input.messages)
  if (messages.length === 0) throw new Error('PageAgent sent no model messages')
  const tools = toolsOf(input.tools)

  const inputFields = {
    ...model,
    messages,
    ...system === undefined ? {} : { system },
    ...tools === undefined ? {} : { tools },
  }
  if (options.retainRequest === true) {
    owner.session.append('browser/page-agent-request', { tabId: pageAgentRequest.tabId, ...inputFields })
  }
  const assembler = new BlockAssembler()
  for await (const chunk of owner.ctx.llm.stream({ ...inputFields,
    ...options.retainRequest === true ? { sessionId: owner.session.id } : {},
    ...options.signal === undefined ? {} : { signal: options.signal },
  })) assembler.push(chunk)
  const finish = assembler.finish
  if (finish.kind === 'error' || finish.kind === 'aborted') throw new Error(finish.failure.message)

  const blocks = assembler.blocks()
  const calls = blocks.filter(block => block.type === 'tool-call')
  const visible = blocks
    .filter((block): block is { type: 'text'; text: string } => block.type === 'text')
    .map(block => block.text)
    .join('')
  return {
    choices: [{
      message: {
        role: 'assistant',
        content: visible || null,
        ...calls.length === 0 ? {} : {
          tool_calls: calls.map(call => ({
            id: call.id,
            type: 'function',
            function: { name: call.name, arguments: call.arguments },
          })),
        },
      },
      finish_reason: calls.length === 0 ? 'stop' : 'tool_calls',
    }],
    usage: {
      prompt_tokens: assembler.usage?.inputTokens ?? 0,
      completion_tokens: assembler.usage?.outputTokens ?? 0,
      total_tokens: (assembler.usage?.inputTokens ?? 0) + (assembler.usage?.outputTokens ?? 0),
    },
  }
}
