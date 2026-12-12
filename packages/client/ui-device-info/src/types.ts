/** Browser descriptions available synchronously in the current document. */

/** Reason the browser cannot supply a description. */
export type DeviceInfoMissingReason = 'unsupported' | 'unavailable'

/** Device categories exposed by browser signals. */
export type BrowserFormFactor = 'desktop' | 'mobile' | 'tablet' | 'tv' | 'xr' | 'automotive' | 'watch' | 'eink'

/** Optional descriptions with individual evidence or missing reasons. */
export type BrowserInfoField = 'platform' | 'browserName' | 'browserVersion' | 'osVersion' | 'formFactor' | 'model'

/** Best-effort descriptions of the current browser's device. */
export interface BrowserDeviceInfo {
  readonly source: 'browser'
  /** Operating-system family. */
  readonly platform?: string
  /** Recognized browser name. */
  readonly browserName?: string
  /** Disclosed version of the recognized browser. */
  readonly browserVersion?: string
  /** Disclosed operating-system version. */
  readonly osVersion?: string
  /** Most specific device category supported by the available signals. */
  readonly formFactor?: BrowserFormFactor
  /** Specific model code when available. */
  readonly model?: string
  /** Origin of each supplied description. */
  readonly evidence: Partial<Record<BrowserInfoField, 'user-agent' | 'browser-feature'>>
  /** Reason for each absent description. */
  readonly missing: Partial<Record<BrowserInfoField, DeviceInfoMissingReason>>
}

/** Synchronous reads from the current page without persistence or transmission. */
export interface DeviceInfoService {
  /**
   * Read descriptions from the current browser.
   * @returns available fields, their evidence and reasons for unavailable fields.
   */
  getClientInfo(): BrowserDeviceInfo
}
