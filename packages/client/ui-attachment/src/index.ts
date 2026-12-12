/** Host half of the browser-only attachment presentation plugin. */

export type { ImageOffloadTarget, ImagesOffloadedData } from './image-offload-event.ts'

/** No host-side behavior; the client half registers the React slot entries. */
export function apply(): void {}
