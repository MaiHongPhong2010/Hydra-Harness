/** Renderer frame ownership shared by a native shell and its browser consumer. */

/** A borrowed frame whose consumer must release it after its GPU reads finish. */
export interface SharedTextureLease {
  /** Frame owned by the native presentation connection. */
  readonly frame: VideoFrame
  /** JSON metadata submitted with this frame, or null when absent. */
  readonly metadata: unknown
  /** End the borrow once rendering has finished. Repeated release does nothing. */
  release(this: void): void
}

/** The native shell's single-consumer frame delivery service. */
export interface SharedTextureClientExport {
  /**
   * Take future frames until unsubscribed or the owning plugin unloads.
   * The native shell rejects a second concurrent consumer. Delivered leases remain
   * owned by the listener until released, including after unsubscribe.
   * @param listener - receives each borrowed frame and its metadata.
   * @returns idempotent cancellation of future delivery.
   */
  onFrame(listener: (lease: SharedTextureLease) => void): () => void
}
