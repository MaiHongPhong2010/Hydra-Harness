/** Browser-facing device directory records returned by the native Host. */

/** One transport or issuer's current state for a device. */
export interface DeviceState {
  readonly source: string
  readonly status: string
  readonly streamId?: string
}

/** A public device record without private recognition or login credentials. */
export interface DeviceInfo {
  readonly id: string
  readonly kind: string
  readonly secure: boolean
  readonly platform?: string
  readonly platformVersion?: string
  readonly model?: string
  readonly browser?: { readonly name: string; readonly version?: string }
  readonly lastLoginAt?: number
  readonly states: readonly DeviceState[]
}

/** Directory visible to the calling authenticated browser. */
export interface DeviceList {
  readonly hostId: string
  readonly currentDeviceId: string | null
  readonly devices: readonly DeviceInfo[]
  readonly pollIntervalMs: number
}

/** Result of asking the admission issuer to sign out another recognized device. */
export interface DeviceLogoutResult {
  readonly status: string
  readonly reason?: string
  readonly issuers?: readonly { readonly issuer: string; readonly state: 'revoked' }[]
}

/** Authenticated browser access to the shared device directory. */
export interface DeviceHubService {
  /** Whether this plugin has an admitted browser connection. */
  readonly available: boolean
  /**
   * Read the current directory through this browser's credential.
   * @returns the Host directory and the caller's recognized device ID.
   */
  list(): Promise<DeviceList>
  /**
   * Ask the issuer to revoke its credentials for another device.
   * @param deviceId - public recognized device ID.
   * @returns the issuer's completed or rejected outcome.
   */
  requestLogout(deviceId: string): Promise<DeviceLogoutResult>
  /** Sign out this connection and end its presence stream. */
  signOut(): Promise<void>
}
