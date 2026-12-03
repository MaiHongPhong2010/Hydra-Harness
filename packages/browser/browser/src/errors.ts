/** Stable failures from any controlled Browser implementation. */
import type { BrowserErrorCode } from './types.ts'

/** Failure carrying a stable code for tool and UI consumers. */
export class BrowserError extends Error {
  constructor(message: string, readonly code: BrowserErrorCode, options?: ErrorOptions) {
    super(message, options)
    this.name = 'BrowserError'
  }
}
