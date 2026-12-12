/**
 * Register a DeepSeek-backed provider in `ctx.web`. It calls the Anthropic-compatible Messages API
 * with native `web_search_20250305`. The provider reuses `DEEPSEEK_API_KEY` but not
 * `DEEPSEEK_BASE_URL`, because search and chat-completions use different bases.
 * @module @hydraharness/harness-web-search-deepseek
 */

import type { Context } from '@hydraharness/cordis'
import z from '@hydraharness/schemastery'
import type {} from '@hydraharness/harness-agent'
import { credentialRef } from '@hydraharness/harness-credentials'
import { installSettingsSection, settingsNamespace } from '@hydraharness/harness-settings'
import { launchEnvironmentOf } from '@hydraharness/harness-launch-environment'
import type {} from '@hydraharness/harness-session'
import type {} from '@hydraharness/harness-web'
import {
  DeepSeekSearchProvider,
  DEEPSEEK_DEFAULT_API_VERSION,
  DEEPSEEK_DEFAULT_BASE_URL,
  DEEPSEEK_DEFAULT_MAX_TOKENS,
  DEEPSEEK_DEFAULT_MAX_USES,
  DEEPSEEK_DEFAULT_MODEL,
} from './provider.ts'
import type { DeepSeekSearchProviderOptions } from './provider.ts'

export {
  DeepSeekSearchProvider,
  DEEPSEEK_DEFAULT_API_VERSION,
  DEEPSEEK_DEFAULT_BASE_URL,
  DEEPSEEK_DEFAULT_MAX_TOKENS,
  DEEPSEEK_DEFAULT_MAX_USES,
  DEEPSEEK_DEFAULT_MODEL,
  DEEPSEEK_PROVIDER_ID,
} from './provider.ts'
export type { DeepSeekSearchLlmRequest, DeepSeekSearchProviderOptions } from './provider.ts'

/** Cordis plugin name used by loader diagnostics. */
export const name = 'web-search-deepseek'

/** The web seam this provider registers into. */
export const inject = ['web']

const DEFAULT_API_KEY_ENV = 'DEEPSEEK_API_KEY'

/** Plugin config (all optional — `apply` fills env-var and constant defaults). */
export interface Config {
  /** Literal DeepSeek API key; prefer {@link apiKeyEnv} so no secret enters configuration files. */
  apiKey?: string
  /** Credential reference resolved for each search; defaults to `DEEPSEEK_API_KEY`. */
  apiKeyEnv?: string
  /** Ordered backup credential references. */
  apiKeyFallbackEnvs?: string[]
  /** Anthropic-compatible endpoint base; `/messages` is appended. */
  baseURL?: string
  /** Anthropic-format model name. Defaults to `deepseek-v4-flash`. */
  model?: string
  /** Ordered backup model IDs at the same Messages endpoint. */
  modelFallbacks?: string[]
  /** `anthropic-version` header value. Defaults to `2023-06-01`. */
  apiVersion?: string
  /** Upper bound on generated tokens for the Messages request. Defaults to 4096. */
  maxTokens?: number
  /** Maximum `web_search` server-tool uses per request. Defaults to 5. */
  maxUses?: number
}

export const Config: z<Config> = z.object({
  apiKey: z.string().role('secret'),
  apiKeyEnv: z.string().role('credential-ref').default(DEFAULT_API_KEY_ENV),
  apiKeyFallbackEnvs: z.array(z.string().role('credential-ref')).default([]),
  // Declared here rather than only at the use site: a configuration surface
  // renders the resolved section, so a default the schema does not carry reads
  // there as no value at all.
  baseURL: z.string(),
  model: z.string().default(DEEPSEEK_DEFAULT_MODEL),
  modelFallbacks: z.array(z.string()).default([]),
  apiVersion: z.string().default(DEEPSEEK_DEFAULT_API_VERSION),
  maxTokens: z.number().step(1).min(1).default(DEEPSEEK_DEFAULT_MAX_TOKENS),
  maxUses: z.number().step(1).min(1).default(DEEPSEEK_DEFAULT_MAX_USES),
})

/**
 * Environment variable naming this provider's endpoint. Deliberately distinct
 * from `$DEEPSEEK_BASE_URL`, which belongs to the chat-completions adapter:
 * search speaks the Anthropic-compatible Messages API, so one variable cannot
 * serve both.
 */
const SEARCH_BASE_URL_ENV = 'DEEPSEEK_SEARCH_BASE_URL'

/** Settings namespace carrying this provider's endpoint, model, and key reference. */
export const WEB_SEARCH_DEEPSEEK_SETTINGS_NAMESPACE = settingsNamespace('web-search-deepseek')

/**
 * Project one resolved section into the options the provider serves its next
 * search with. Environment fallbacks stay here rather than in the provider:
 * every value it reads is already fully defaulted.
 * @param ctx - plugin context supplying the credential and environment planes.
 * @param config - the currently authoritative section.
 * @returns options for one search.
 */
function resolveOptions(ctx: Context, config: Config): DeepSeekSearchProviderOptions {
  const apiKeyEnv = credentialRef(config.apiKeyEnv ?? DEFAULT_API_KEY_ENV)
  const literalApiKey = config.apiKey !== undefined && config.apiKey.length > 0
    ? config.apiKey
    : undefined
  const resolveKey = (ref: ReturnType<typeof credentialRef>) => async () => {
    const credentials = ctx.get('credentials')
    if (credentials !== undefined) return (await credentials.resolve(ref))?.value
    const ambient = launchEnvironmentOf(ctx).get(ref)
    return ambient !== undefined && ambient.value.length > 0 ? ambient.value : undefined
  }
  return {
    ...literalApiKey === undefined ? {} : { apiKey: literalApiKey },
    resolveApiKey: resolveKey(apiKeyEnv),
    resolveFallbackKeys: (config.apiKeyFallbackEnvs ?? []).map(ref => resolveKey(credentialRef(ref))),
    apiKeyEnv,
    baseURL: config.baseURL
      ?? launchEnvironmentOf(ctx).get(SEARCH_BASE_URL_ENV)?.value
      ?? DEEPSEEK_DEFAULT_BASE_URL,
    model: config.model ?? DEEPSEEK_DEFAULT_MODEL,
    modelFallbacks: config.modelFallbacks ?? [],
    apiVersion: config.apiVersion ?? DEEPSEEK_DEFAULT_API_VERSION,
    maxTokens: config.maxTokens ?? DEEPSEEK_DEFAULT_MAX_TOKENS,
    maxUses: config.maxUses ?? DEEPSEEK_DEFAULT_MAX_USES,
    recordRequest: (request) => {
      ctx.get('agents')?.currentInitiator()?.session.append(
        'web/deepseek-search-llm-request',
        request,
      )
    },
  }
}

/** Register the DeepSeek search provider with `ctx.web`. */
export function apply(ctx: Context, config: Config): void {
  let current: () => Config = () => config
  installSettingsSection(ctx, WEB_SEARCH_DEEPSEEK_SETTINGS_NAMESPACE, Config, config, {
    setSource: (source) => {
      current = source
    },
    // The registration carries no resolved value: the provider projects the
    // section per search, so a committed change needs no re-registration.
    onChange: () => {},
    validate: (settings) => {
      for (const ref of settings.apiKeyFallbackEnvs as string[]) credentialRef(ref)
      if (settings.modelFallbacks?.some(model => model.trim() === '')) throw new Error('Backup search models must have non-empty IDs.')
    },
  })
  ctx.web.registerSearchProvider(new DeepSeekSearchProvider(() => resolveOptions(ctx, current())))
  ctx.inject(['settings'], async (sctx) => {
    const legacy = sctx.settings.describe().find(item => item.ns === WEB_SEARCH_DEEPSEEK_SETTINGS_NAMESPACE)
    const defaults = Config({})
    const configured = Object.keys(legacy?.user ?? {}).length > 0
      || Object.entries(config).some(([key, value]) => Array.isArray(value) ? value.length > 0 : value !== defaults[key as keyof Config])
    await ctx.web.migrateSearchSelection('deepseek-official', configured)
  })
  ctx.inject(['settings', 'credentials'], async (sctx) => {
    const legacy = sctx.settings.describe().find(item => item.ns === WEB_SEARCH_DEEPSEEK_SETTINGS_NAMESPACE)
    const key = (legacy?.user as Config | undefined)?.apiKey
    if (typeof key !== 'string' || key.length === 0 || !sctx.settings.writable) return
    // A separate reference preserves any independently configured chat credential.
    const ref = credentialRef('HYDRA_DEEPSEEK_SEARCH_API_KEY')
    try {
      if ((await sctx.credentials.resolve(ref))?.value !== key) await sctx.credentials.set(ref, key)
      await sctx.settings.mutate(WEB_SEARCH_DEEPSEEK_SETTINGS_NAMESPACE, [
        { op: 'set', path: ['apiKeyEnv'], value: ref },
        { op: 'unset', path: ['apiKey'] },
      ], legacy?.revision)
    } catch {
      // Keep the legacy key until both durable writes are acknowledged; retry on reload.
      ctx.logger('web-search').warn('DeepSeek search credential migration could not finish; the existing configuration is retained.')
    }
  })
}
