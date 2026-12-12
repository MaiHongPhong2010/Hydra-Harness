/** Durable image selection for model-history offload. */
export interface ImageOffloadTarget {
  /** Non-negative safe-integer sequence of the source event containing the images. */
  readonly seq: number
  /** Nonempty, strictly increasing zero-based image occurrences in the source event's model-visible content. */
  readonly imageIndexes: readonly number[]
}

/** Images replaced by omission text when deriving later model requests. */
export interface ImagesOffloadedData {
  /** Nonempty selections with distinct source event sequences. */
  readonly targets: readonly ImageOffloadTarget[]
}

declare module '@hydraharness/harness-session/types' {
  interface SessionEventMap {
    /** Image occurrences omitted from later model requests while their stored attachments remain available. */
    'image/offload': ImagesOffloadedData
  }
}
