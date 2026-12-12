/** Current-document collection of browser descriptions and field-level evidence. */
import type { BrowserDeviceInfo, BrowserInfoField } from './types.ts'
import { readUserAgent } from './user-agent.ts'

const FIELDS: readonly BrowserInfoField[] = ['platform', 'browserName', 'browserVersion', 'osVersion', 'formFactor', 'model']

/**
 * Read browser signals synchronously at the time of the call.
 * @returns descriptions and evidence, or unsupported fields outside a browser.
 */
export function getClientInfo(): BrowserDeviceInfo {
  const environment = typeof navigator === 'undefined' ? undefined : navigator
  const description = readUserAgent(environment?.userAgent ?? '')
  const ipad = description.platform === 'macOS' && environment?.platform === 'MacIntel'
    && environment.maxTouchPoints > 1 && 'standalone' in environment && typeof environment.standalone === 'boolean'
  if (ipad) {
    description.platform = 'iOS'
    description.formFactor = 'tablet'
    delete description.osVersion
  }
  const result: BrowserDeviceInfo = { source: 'browser', ...description, evidence: {}, missing: {} }
  for (const field of FIELDS) {
    if (description[field] === undefined) result.missing[field] = environment === undefined ? 'unsupported' : 'unavailable'
    else result.evidence[field] = ipad && (field === 'platform' || field === 'formFactor') ? 'browser-feature' : 'user-agent'
  }
  return result
}
