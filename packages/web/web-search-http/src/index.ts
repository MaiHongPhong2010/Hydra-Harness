/** Built-in and configurable JSON search providers registered on the web service. */

import type { Context } from '@hydraharness/cordis'
import z from '@hydraharness/schemastery'
import { credentialRef } from '@hydraharness/harness-credentials'
import { launchEnvironmentOf } from '@hydraharness/harness-launch-environment'
import { installSettingsSection, settingsNamespace } from '@hydraharness/harness-settings'
import { WEB_SEARCH_CAPABILITIES } from '@hydraharness/harness-web'
import type { SearchConfigField, WebSearchProviderDescriptor } from '@hydraharness/harness-web'
import { HttpSearchProvider, validateSearchConfig } from './provider.ts'
import type { HttpSearchConfig } from './provider.ts'

export { HttpSearchProvider, validateSearchConfig } from './provider.ts'
export type { HttpSearchConfig } from './provider.ts'

/** Cordis plugin name. */
export const name = 'web-search-http'
/** Search registry required by the HTTP provider registrations. */
export const inject = ['web']

const fields: SearchConfigField[] = [
  { key: 'displayName', label: 'Provider Name', kind: 'text' },
  { key: 'endpoint', label: 'Endpoint', kind: 'text' },
  { key: 'method', label: 'HTTP Method', kind: 'select', options: ['POST', 'GET'] },
  { key: 'auth', label: 'Authentication', kind: 'select', options: ['none', 'bearer', 'api_key_header', 'custom_header'] },
  { key: 'authHeader', label: 'API Key / Custom Header Name', kind: 'text' },
  { key: 'queryField', label: 'Query Field', kind: 'text' },
  { key: 'limitField', label: 'Limit Field', kind: 'text' },
  { key: 'resultsPath', label: 'Results Path', kind: 'text' },
  { key: 'titleField', label: 'Title Field', kind: 'text' },
  { key: 'urlField', label: 'URL Field', kind: 'text' },
  { key: 'snippetField', label: 'Snippet Field', kind: 'text' },
  { key: 'maxResults', label: 'Provider Result Limit', kind: 'number' },
  { key: 'timeoutMs', label: 'Provider Timeout (ms)', kind: 'number', advanced: true },
  { key: 'maxResponseBytes', label: 'Maximum Response Bytes', kind: 'number', advanced: true },
  { key: 'headerRefs', label: 'Custom Headers', kind: 'json', advanced: true, hint: 'JSON mapping header names to credential references; store values through Credentials.' },
  { key: 'staticBody', label: 'Static Request JSON', kind: 'json', advanced: true, hint: 'Non-secret request fields only.' },
  ...[
    ['countryField', 'Country Field'], ['languageField', 'Language Field'], ['typeField', 'Search Type Field'],
    ['dateField', 'Date Field'], ['publishedAtField', 'Published Date Mapping'], ['scoreField', 'Score Mapping'],
    ['apiKeyEnv', 'Credential Reference'],
  ].map(([key, label]) => ({ key: key as string, label: label as string, kind: 'text' as const, advanced: true })),
]

/** Custom provider settings contain credential references and non-secret mapping values. */
export const CustomConfig: z<Partial<HttpSearchConfig>, HttpSearchConfig> = z.object({
  displayName: z.string().default('My Search Provider'),
  endpoint: z.string().default(''),
  method: z.union(['POST', 'GET']).default('POST'),
  auth: z.union(['none', 'bearer', 'api_key_header', 'custom_header']).default('api_key_header'),
  authHeader: z.string().default('X-API-KEY'),
  apiKeyEnv: z.string().role('credential-ref').default('CUSTOM_SEARCH_API_KEY'),
  apiKeyFallbackEnvs: z.array(z.string().role('credential-ref')).default([]),
  queryField: z.string().default('q'),
  limitField: z.string().default('num'),
  resultsPath: z.string().default('results'),
  titleField: z.string().default('title'),
  urlField: z.string().default('url'),
  snippetField: z.string().default('snippet'),
  publishedAtField: z.string().default(''),
  scoreField: z.string().default(''),
  positionField: z.string().default(''),
  countryField: z.string().default(''),
  languageField: z.string().default(''),
  typeField: z.string().default(''),
  dateField: z.string().default(''),
  headerRefs: z.string().default('{}'),
  staticBody: z.string().default('{}'),
  timeoutMs: z.number().step(1).min(1).max(600000).default(60000),
  maxResponseBytes: z.number().step(1).min(1).default(5_000_000),
  maxResults: z.number().step(1).min(1).max(100).default(8),
})

type BuiltinConfig = Pick<Partial<HttpSearchConfig>, 'apiKeyEnv' | 'apiKeyFallbackEnvs' | 'maxResults' | 'timeoutMs' | 'maxResponseBytes'>

function builtinConfig(apiKeyEnv: string): z<BuiltinConfig> {
  return z.object({
    apiKeyEnv: z.string().role('credential-ref').default(apiKeyEnv),
    apiKeyFallbackEnvs: z.array(z.string().role('credential-ref')).default([]),
    maxResults: z.number().step(1).min(1).max(100).default(8),
    timeoutMs: z.number().step(1).min(1).max(600000).default(60000),
    maxResponseBytes: z.number().step(1).min(1).default(5_000_000),
  })
}

/** Operator bases for the independent saved provider sections. */
export interface Config {
  /** Serper credential reference and request limits. */
  serper?: BuiltinConfig
  /** Firecrawl credential reference and request limits. */
  firecrawl?: BuiltinConfig
  /** TinyFish credential reference and request limits. */
  tinyfish?: BuiltinConfig
  /** Other provider endpoint, authentication, and JSON mappings. */
  custom?: Partial<HttpSearchConfig>
}

/** Provider configurations are validated before registration. */
export const Config: z<Config> = z.object({
  serper: builtinConfig('SERPER_API_KEY'),
  firecrawl: builtinConfig('FIRECRAWL_API_KEY'),
  tinyfish: builtinConfig('TINYFISH_API_KEY'),
  custom: CustomConfig,
})

/**
 * Mount HTTP adapters with independently hot-reloaded settings and credentials.
 * @param ctx - search, settings, and credential services.
 * @param config - optional deployment overrides.
 */
export function apply(ctx: Context, config: Config): void {
  const serper = CustomConfig({
    ...config.serper,
    endpoint: 'https://google.serper.dev/search', method: 'POST', auth: 'api_key_header', authHeader: 'X-API-KEY',
    apiKeyEnv: config.serper?.apiKeyEnv ?? 'SERPER_API_KEY',
    resultsPath: 'organic', titleField: 'title', urlField: 'link', snippetField: 'snippet', positionField: 'position',
    queryField: 'q', limitField: 'num', countryField: 'gl', languageField: 'hl',
  })
  const controls = fields.filter(field => ['maxResults', 'apiKeyEnv', 'timeoutMs', 'maxResponseBytes'].includes(field.key))
  register(ctx, 'serper', 'Serper.dev', serper, controls)
  register(ctx, 'firecrawl', 'Firecrawl', CustomConfig({
    apiKeyEnv: 'FIRECRAWL_API_KEY', ...config.firecrawl,
    endpoint: 'https://api.firecrawl.dev/v2/search', auth: 'bearer',
    queryField: 'query', limitField: 'limit', countryField: 'country',
    resultsPath: 'data.web', snippetField: 'description',
  }), controls)
  register(ctx, 'tinyfish', 'TinyFish', CustomConfig({
    apiKeyEnv: 'TINYFISH_API_KEY', ...config.tinyfish,
    endpoint: 'https://api.search.tinyfish.ai', method: 'GET',
    queryField: 'query', limitField: '', countryField: 'location', languageField: 'language',
    publishedAtField: 'date', positionField: 'position',
  }), controls)
  register(ctx, 'custom', 'Other', CustomConfig(config.custom ?? {}), fields)
}

/** Register one adapter and its saved configuration without retaining resolved keys. */
function register(ctx: Context, id: string, displayName: string, base: HttpSearchConfig, controls: SearchConfigField[]): void {
  validateSearchConfig(base)
  let current = () => base
  const descriptor: WebSearchProviderDescriptor = {
    id, displayName, configurable: true, capabilities: WEB_SEARCH_CAPABILITIES,
    settingsNs: `web-search-${id}`, credentialRef: base.apiKeyEnv, fields: controls,
  }
  installSettingsSection(ctx, settingsNamespace(descriptor.settingsNs), CustomConfig, base, {
    setSource: (source) => { current = source }, onChange: () => {}, validate: validateSearchConfig,
  })
  ctx.web.registerSearchProvider(new HttpSearchProvider(descriptor, () => current(), async (ref) => {
    const credentials = ctx.get('credentials')
    if (credentials !== undefined) return (await credentials.resolve(credentialRef(ref)))?.value
    return launchEnvironmentOf(ctx).get(ref)?.value
  }))
}
