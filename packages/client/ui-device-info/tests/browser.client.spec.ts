import { afterEach, describe, expect, it, vi } from 'vitest'
import { getClientInfo } from '../src/browser.ts'
import type { BrowserDeviceInfo, BrowserInfoField } from '../src/types.ts'

const FIELDS: readonly BrowserInfoField[] = ['platform', 'browserName', 'browserVersion', 'osVersion', 'formFactor', 'model']

function collect(userAgent: string, features: Record<string, unknown> = {}): BrowserDeviceInfo {
  vi.stubGlobal('navigator', { userAgent, ...features })
  const result = getClientInfo()
  for (const field of FIELDS) {
    expect(result.evidence[field] !== undefined).toBe(result[field] !== undefined)
    expect(result.missing[field] !== undefined).toBe(result[field] === undefined)
  }
  expect(result.source).toBe('browser')
  return result
}

afterEach(() => vi.unstubAllGlobals())

describe('current browser descriptions', () => {
  it.each([
    ['Edg/145.0.0.0', 'Edge', '145'],
    ['EdgiOS/12.3', 'Edge', '12.3'],
    ['OPR/100.2', 'Opera', '100.2'],
    ['OPiOS/17.4', 'Opera', '17.4'],
    ['SamsungBrowser/28.1', 'Samsung Internet', '28.1'],
    ['Electron/35.2', 'Electron', '35.2'],
    ['Firefox/138.0', 'Firefox', '138.0'],
    ['FxiOS/138.0', 'Firefox', '138.0'],
    ['Chromium/144.0.0.0', 'Chromium', '144'],
    ['HeadlessChrome/144.0.0.0', 'Chrome', '144'],
    ['CriOS/124.2', 'Chrome', '124.2'],
  ])('recognizes %s before generic Chrome and Safari tokens', (token, browserName, browserVersion) => {
    expect(collect(`${token} Chrome/144.0.0.0 Safari/537.36`)).toMatchObject({ browserName, browserVersion })
  })

  it('keeps evidence and unavailable reasons complementary', () => {
    expect(collect('Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/144.0.0.0 Safari/537.36')).toEqual({
      source: 'browser', platform: 'Windows', formFactor: 'desktop', browserName: 'Chrome', browserVersion: '144',
      evidence: { platform: 'user-agent', formFactor: 'user-agent', browserName: 'user-agent', browserVersion: 'user-agent' },
      missing: { osVersion: 'unavailable', model: 'unavailable' },
    })
  })

  it.each([
    ['Windows NT 6.1', 'Windows', 'desktop', '7'],
    ['Windows NT 6.2', 'Windows', 'desktop', '8'],
    ['Windows NT 6.3', 'Windows', 'desktop', '8.1'],
    ['Windows Phone', 'Windows', 'desktop', undefined],
    ['CrOS x86_64 14541.0.0', 'Chrome OS', 'desktop', undefined],
    ['Macintosh; Intel Mac OS X 14_3', 'macOS', 'desktop', '14.3'],
    ['Macintosh; Intel Mac OS X 10_15_7', 'macOS', 'desktop', undefined],
    ['X11; Linux x86_64', 'Linux', 'desktop', undefined],
    ['iPhone; CPU iPhone OS 18_4 like Mac OS X', 'iOS', 'mobile', '18.4'],
    ['iPad; CPU OS 17_1 like Mac OS X', 'iOS', 'tablet', '17.1'],
  ])('interprets only disclosed OS precision for %s', (userAgent, platform, formFactor, osVersion) => {
    const result = collect(`Mozilla/5.0 (${userAgent})`)
    expect(result).toMatchObject({ platform, formFactor })
    expect(result.osVersion).toBe(osVersion)
  })

  it('omits frozen iOS version on Safari 26 and records browser precision', () => {
    const result = collect('Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) Version/26.0 Mobile/15E148 Safari/604.1')
    expect(result).toMatchObject({ browserName: 'Safari', browserVersion: '26.0', platform: 'iOS', formFactor: 'mobile' })
    expect(result.osVersion).toBeUndefined()
    expect(collect('Safari/604.1').browserVersion).toBeUndefined()
    expect(collect('Edg/').browserVersion).toBeUndefined()
  })

  it('refines a desktop Mac user agent only with the complete iPad feature evidence', () => {
    const userAgent = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_1) Version/18.0 Safari/605.1.15'
    const features = { platform: 'MacIntel', maxTouchPoints: 5, standalone: false }
    const ipad = collect(userAgent, features)
    expect(ipad).toMatchObject({ platform: 'iOS', formFactor: 'tablet', evidence: { platform: 'browser-feature', formFactor: 'browser-feature', browserName: 'user-agent' } })
    expect(ipad.osVersion).toBeUndefined()
    for (const incomplete of [
      { platform: 'MacIntel', maxTouchPoints: 5 },
      { ...features, maxTouchPoints: 1 },
      { ...features, standalone: undefined },
      { ...features, platform: 'Linux' },
    ]) expect(collect(userAgent, incomplete)).toMatchObject({ platform: 'macOS', formFactor: 'desktop', osVersion: '14.1' })
  })

  it('keeps actual Android model codes and removes language and generic placeholders', () => {
    expect(collect('Mozilla/5.0 (Linux; Android 14; en-US; Pixel 8 Build/AP1A.240305.019) Mobile Chrome/124.0.0.0')).toMatchObject({ platform: 'Android', osVersion: '14', model: 'Pixel 8', formFactor: 'mobile' })
    const reduced = collect('Mozilla/5.0 (Linux; Android 10; K) Chrome/124.0.0.0 Mobile')
    expect(reduced.model).toBeUndefined()
    expect(reduced.osVersion).toBeUndefined()
    expect(collect('Mozilla/5.0 (Linux; Android 13; Tablet)').formFactor).toBe('tablet')
    expect(collect('Mozilla/5.0 (Linux; Android 13)').formFactor).toBeUndefined()
    for (const model of ['unknown', 'generic', 'android', 'mobile', 'phone', 'iPhone', 'iPad', 'iPod', 'Macintosh', 'MacIntel', 'Linux', 'wv', 'arm64', 'aarch64', 'x86_64', 'rv:1', 'Build/123', '']) {
      expect(collect(`Mozilla/5.0 (Android 14; U; en; ${model})`).model).toBeUndefined()
    }
  })

  it('uses explicit TV and XR tokens over the broader platform class', () => {
    for (const token of ['SmartTV', 'Smart-TV', 'HbbTV', 'Android TV']) expect(collect(`Android 13 ${token}`).formFactor).toBe('tv')
    for (const token of ['Quest', 'OculusBrowser']) expect(collect(`Linux ${token}`).formFactor).toBe('xr')
  })

  it('reads current signals on every call and returns independent evidence maps', () => {
    const first = collect('Firefox/138.0')
    const second = collect('Chrome/144.0.0.0')
    first.evidence.browserName = 'browser-feature'
    expect(second.browserName).toBe('Chrome')
    expect(second.evidence.browserName).toBe('user-agent')
    expect(collect('unrecognized')).toEqual({ source: 'browser', evidence: {}, missing: Object.fromEntries(FIELDS.map(field => [field, 'unavailable'])) })
  })

  it('reports unsupported fields when no browser is present', () => {
    vi.stubGlobal('navigator', undefined)
    expect(getClientInfo()).toEqual({ source: 'browser', evidence: {}, missing: Object.fromEntries(FIELDS.map(field => [field, 'unsupported'])) })
  })
})
