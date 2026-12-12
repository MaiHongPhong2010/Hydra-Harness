import { afterEach, expect, it, vi } from 'vitest'
import { HarnessClient, type SdkEncodedImageBlock, type SdkPromptContentBlock } from '../src/index.ts'
import { normalizeInput } from '../src/api.ts'

afterEach(() => { vi.restoreAllMocks() })

it('exposes inline raster inputs through the public SDK and forwards their exact wire fields', async () => {
  const image: SdkEncodedImageBlock = { type: 'image', data: 'AAEC', mimeType: 'image/png', name: 'sample.png' }
  const input: SdkPromptContentBlock[] = [{ type: 'text', text: 'Describe this' }, image]
  expect(normalizeInput(input)).toBe(input)
  const client = new HarnessClient({ command: process.execPath })
  const send = vi.spyOn(client, 'request').mockResolvedValue({ messageId: 'image-message' })
  expect(await client.prompt('images', input)).toBe('image-message')
  expect(send).toHaveBeenCalledExactlyOnceWith('session/prompt', { sessionId: 'images', contentBlocks: input })
})
