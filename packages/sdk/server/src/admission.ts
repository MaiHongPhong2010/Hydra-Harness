/** SDK inline raster admission through the deployment's attachment store. @module */

import { admitEncodedImages, type AttachmentStore, type EncodedImageAttachment } from '@hydraharness/harness-attachment'
import type { ContentBlock } from '@hydraharness/harness-llm'
import type { SdkEncodedImageBlock, SdkPromptContentBlock } from '@hydraharness/harness-sdk-protocol'
import assert from 'node:assert/strict'

function isEncodedImage(block: SdkPromptContentBlock): block is SdkEncodedImageBlock {
  return block.type === 'image' && 'data' in block
}

/**
 * Admit inline images as one ordered batch; durable blocks pass through unchanged.
 * @param blocks - SDK prompt input in message order.
 * @param attachments - optional deployment-owned global store, required for inline images.
 * @returns durable user content after every inline image has been admitted.
 */
export async function admitPromptContent(
  blocks: SdkPromptContentBlock[],
  attachments: AttachmentStore | undefined,
): Promise<ContentBlock[]> {
  const images = blocks.filter(isEncodedImage)
  if (images.length === 0) return blocks as ContentBlock[]
  if (attachments === undefined) throw new Error('SDK inline images require a configured attachments service')
  const encoded = images.map((image): EncodedImageAttachment => {
    if (typeof image.data !== 'string'
      || !['image/png', 'image/jpeg', 'image/webp', 'image/gif'].includes(image.mimeType)
      || (image.name !== undefined && typeof image.name !== 'string')) {
      throw new TypeError('Invalid SDK inline image: expected base64 data, a supported mimeType, and optional string name')
    }
    return { data: image.data, mediaType: image.mimeType, ...(image.name === undefined ? {} : { name: image.name }) }
  })
  const references = await admitEncodedImages(attachments, encoded)
  let index = 0
  return blocks.map((block) => {
    if (!isEncodedImage(block)) return block
    const attachment = references[index++]
    assert(attachment !== undefined, 'attachment store must return one reference per admitted image')
    return { type: 'image', attachment }
  })
}
