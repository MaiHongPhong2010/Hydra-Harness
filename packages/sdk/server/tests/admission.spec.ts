import { expect, it, vi } from 'vitest'
import { AttachmentId, type AttachmentStore, type ImageAttachmentRef, type SaveImageAttachment } from '@hydraharness/harness-attachment'
import type { ContentBlock } from '@hydraharness/harness-llm'
import type { SdkPromptContentBlock } from '@hydraharness/harness-sdk-protocol'
import { admitPromptContent } from '../src/admission.ts'

function storeOf() {
  const saveImages = vi.fn(async (images: readonly SaveImageAttachment[]): Promise<ImageAttachmentRef[]> => images.map((image, index) => ({
    attachmentId: AttachmentId(`sha256:input-${index}`), mediaType: image.mediaType,
    bytes: image.data.byteLength, width: 1, height: 1,
    ...(image.name === undefined ? {} : { name: image.name }),
  })))
  return { store: { saveImages } as unknown as AttachmentStore, saveImages }
}

it('preserves durable content verbatim without requiring an attachment provider', async () => {
  const blocks: ContentBlock[] = [{ type: 'text', text: 'existing message' }, {
    type: 'image', attachment: {
      attachmentId: AttachmentId('sha256:existing'), mediaType: 'image/png', bytes: 7, width: 1, height: 1,
    },
  }]
  expect(await admitPromptContent(blocks, undefined)).toBe(blocks)
})

it('admits inline images as one batch and preserves interleaved durable blocks and names', async () => {
  const { store, saveImages } = storeOf()
  const before: ContentBlock = { type: 'text', text: 'before' }
  const middle: ContentBlock = { type: 'text', text: 'between' }
  const blocks: SdkPromptContentBlock[] = [before, { type: 'image', data: 'AAEC', mimeType: 'image/png', name: 'source.png' }, middle,
    { type: 'image', data: 'AwQ=', mimeType: 'image/webp' }]
  const result = await admitPromptContent(blocks, store)
  expect(saveImages).toHaveBeenCalledExactlyOnceWith([
    { data: Uint8Array.of(0, 1, 2), mediaType: 'image/png', name: 'source.png' },
    { data: Uint8Array.of(3, 4), mediaType: 'image/webp' },
  ])
  expect(result[0]).toBe(before)
  expect(result[2]).toBe(middle)
  expect(result[1]).toEqual({ type: 'image', attachment: {
    attachmentId: 'sha256:input-0', mediaType: 'image/png', bytes: 3, width: 1, height: 1, name: 'source.png',
  } })
  expect(result[3]).toEqual({ type: 'image', attachment: {
    attachmentId: 'sha256:input-1', mediaType: 'image/webp', bytes: 2, width: 1, height: 1,
  } })
  expect(blocks[1]).toHaveProperty('data', 'AAEC')
})

it('requires the configured attachment provider only when an inline image is present', async () => {
  await expect(admitPromptContent([{ type: 'image', data: 'AAEC', mimeType: 'image/png' }], undefined))
    .rejects.toThrow('configured attachments service')
})

it('rejects malformed inline images and non-canonical base64 before any batch save', async () => {
  const { store, saveImages } = storeOf()
  for (const image of [
    { type: 'image', data: 'AAEC', mimeType: 'image/svg+xml' },
    { type: 'image', data: 42, mimeType: 'image/png' },
    { type: 'image', data: 'AAEC', mimeType: 'image/png', name: 42 },
    { type: 'image', data: 'AAA', mimeType: 'image/png' },
  ]) {
    await expect(admitPromptContent([image as SdkPromptContentBlock], store)).rejects.toThrow()
  }
  expect(saveImages).not.toHaveBeenCalled()
})

it('propagates batch admission failure without exposing partial user content', async () => {
  const { store, saveImages } = storeOf()
  const refused = Object.assign(new Error('image count limit'), { code: 'TOO_MANY_IMAGES' })
  saveImages.mockRejectedValueOnce(refused)
  await expect(admitPromptContent([{ type: 'image', data: 'AAEC', mimeType: 'image/gif' }], store)).rejects.toBe(refused)
})
