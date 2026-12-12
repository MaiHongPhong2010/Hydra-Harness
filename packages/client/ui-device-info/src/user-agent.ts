/*! @license DeepSeek browser User-Agent rules
 * MIT License
 *
 * Copyright (c) 2026 DeepSeek
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */
/** Interpret explicit User-Agent tokens with reduced-version placeholders omitted. */
import type { BrowserDeviceInfo } from './types.ts'

type Description = { -readonly [Field in keyof Omit<BrowserDeviceInfo, 'source' | 'missing' | 'evidence'>]: BrowserDeviceInfo[Field] }

const BROWSERS: readonly (readonly [string, RegExp])[] = [
  ['Edge', /\bEdg(?:e|A|iOS)?\/(\d+(?:\.\d+)*)?/i],
  ['Opera', /\b(?:OPR|OPiOS)\/(\d+(?:\.\d+)*)?/i],
  ['Samsung Internet', /\bSamsungBrowser\/(\d+(?:\.\d+)*)?/i],
  ['Electron', /\bElectron\/(\d+(?:\.\d+)*)?/i],
  ['Firefox', /\b(?:Firefox|FxiOS)\/(\d+(?:\.\d+)*)?/i],
  ['Chromium', /\bChromium\/(\d+(?:\.\d+)*)?/i],
  ['Chrome', /\b(?:Chrome|CriOS|HeadlessChrome)\/(\d+(?:\.\d+)*)?/i],
]

function modelName(candidate: string): string | undefined {
  const value = candidate.trim()
  const generic = /^(?:K|unknown|generic|android|mobile|tablet|phone|iPhone|iPad|iPod|Macintosh|MacIntel|Linux|wv|arm\w*|aarch64|x86\w*)$/i
  if (!value || generic.test(value) || /^(?:rv:|Build\/)/i.test(value)) return undefined
  return value
}

/**
 * Interpret disclosed browser, operating-system and model tokens.
 * @param userAgent - current browser User-Agent string.
 * @returns available descriptions with unsupported precision omitted.
 */
export function readUserAgent(userAgent: string): Description {
  const result: Description = {}
  for (const [name, expression] of BROWSERS) {
    const match = expression.exec(userAgent)
    if (!match) continue
    result.browserName = name
    if (match[1]) result.browserVersion = match[1].replace(/^(\d+)\.0\.0\.0$/, '$1')
    break
  }
  if (result.browserName === undefined && /\bSafari\//i.test(userAgent)) {
    result.browserName = 'Safari'
    const version = /\bVersion\/(\d+(?:\.\d+)*)/i.exec(userAgent)?.[1]
    if (version) result.browserVersion = version
  }
  if (/\b(?:iPhone|iPad|iPod)\b/i.test(userAgent)) {
    result.platform = 'iOS'
    result.formFactor = /\biPad\b/i.test(userAgent) ? 'tablet' : 'mobile'
    const version = /\b(?:CPU(?: iPhone)? OS|iPhone OS) ([\d_]+)/i.exec(userAgent)?.[1]?.replaceAll('_', '.')
    const safari = /\bVersion\/(\d+)/.exec(userAgent)?.[1]
    if (version && !(Number(safari) >= 26 && Number(version.split('.')[0]) <= 18)) result.osVersion = version
  } else if (/\bAndroid\b/i.test(userAgent)) {
    result.platform = 'Android'
    const tokens = /\bAndroid(?:\s+[\d.]+)?;([^)]*)/i.exec(userAgent)?.[1]
      ?.split(';').map(token => token.replace(/\s+Build\/.*$/i, '').trim())
    const model = tokens?.find(token => !/^(?:U|[a-z]{2}(?:[-_][a-z]{2})?)$/i.test(token) && modelName(token) !== undefined)
    if (model !== undefined) result.model = model
    const version = /\bAndroid\s+([\d.]+)/i.exec(userAgent)?.[1]
    if (version && !(version === '10' && tokens?.includes('K'))) result.osVersion = version
    if (/\bMobile\b/i.test(userAgent)) result.formFactor = 'mobile'
    else if (/\bTablet\b/i.test(userAgent)) result.formFactor = 'tablet'
  } else if (/\bWindows (?:NT|Phone|CE)\b/i.test(userAgent)) {
    result.platform = 'Windows'
    result.formFactor = 'desktop'
    const versions: Readonly<Record<string, string>> = { '6.1': '7', '6.2': '8', '6.3': '8.1' }
    const version = /\bWindows NT ([\d.]+)/i.exec(userAgent)?.[1]
    const known = version && versions[version]
    if (known) result.osVersion = known
  } else if (/\bCrOS\b/i.test(userAgent)) {
    result.platform = 'Chrome OS'
    result.formFactor = 'desktop'
  } else if (/\bMacintosh\b/i.test(userAgent)) {
    result.platform = 'macOS'
    result.formFactor = 'desktop'
    const version = /\bMac OS X (\d+(?:[_.]\d+)*)/i.exec(userAgent)?.[1]?.replaceAll('_', '.')
    if (version && version !== '10.15.7') result.osVersion = version
  } else if (/\bLinux\b/i.test(userAgent)) {
    result.platform = 'Linux'
    result.formFactor = 'desktop'
  }
  if (/\b(?:SmartTV|Smart-TV|HbbTV|Android TV)\b/i.test(userAgent)) result.formFactor = 'tv'
  else if (/\b(?:Quest|OculusBrowser)\b/i.test(userAgent)) result.formFactor = 'xr'
  return result
}
