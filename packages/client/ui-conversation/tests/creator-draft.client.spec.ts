import { describe, expect, it, vi } from 'vitest'
import type { ClientContext } from '@hydraharness/harness-client-runtime/client'
import type { DraftAttachmentId } from '../src/client/input/contract.ts'
import { SessionInputShell } from '../src/client/input/facade.ts'

function bench() {
  const sink = vi.fn(async () => ({ kind: 'success' as const }))
  const input = new SessionInputShell({ actx: {} as ClientContext, defaultSink: sink,
    commandImages: { serialize: async () => [], release: () => {}, unsupportedNotice: () => 'unsupported' } })
  return { input, sink }
}

describe('Creator draft adoption', () => {
  it('appends once and retains all draft attachments without submitting', () => {
    const { input, sink } = bench()
    input.setDraft('My unsent text ')
    input.addImages(['image' as DraftAttachmentId])
    input.addFiles(['file' as DraftAttachmentId])
    input.addBrowserAnnotations(['annotation' as DraftAttachmentId])
    expect(input.appendCreatorDraft('Create a plugin')).toBe(true)
    expect(input.snapshot).toMatchObject({ draft: 'My unsent text \n\nCreate a plugin',
      imageIds: ['image'], fileIds: ['file'], browserAnnotationIds: ['annotation'] })
    input.undo()
    expect(input.snapshot.draft).toBe('My unsent text ')
    expect(sink).not.toHaveBeenCalled()
    input.dispose()
  })

  it('restores an identical prefix verbatim before the deferred Creator suffix and preserves it through undo', () => {
    const { input, sink } = bench()
    input.addFiles(['file' as DraftAttachmentId])
    expect(input.appendCreatorDraft('same prefix')).toBe(true)
    const mirror = vi.fn()
    const stop = input.bindMirror(mirror, 'same prefix')
    expect(input.snapshot.draft).toBe('same prefix\n\nsame prefix')
    expect(mirror).toHaveBeenLastCalledWith('same prefix\n\nsame prefix')
    input.undo()
    input.undo()
    expect(input.snapshot.draft).toBe('same prefix')
    expect(input.snapshot.fileIds).toEqual(['file'])
    input.redo()
    expect(input.snapshot.draft).toBe('same prefix\n\nsame prefix')
    expect(sink).not.toHaveBeenCalled()
    stop()
    input.dispose()
  })

  it('adopts stored text as a baseline and combines multiple unmounted requests in order', () => {
    const { input } = bench()
    input.appendCreatorDraft('first')
    input.appendCreatorDraft('second')
    const stop = input.bindMirror(() => {}, ' restored \n')
    expect(input.snapshot.draft).toBe(' restored \n\n\nfirst\n\nsecond')
    input.undo()
    input.undo()
    expect(input.snapshot.draft).toBe(' restored \n')
    stop()
    input.dispose()
  })

  it('keeps later local edits instead of adopting stale stored text', () => {
    const { input } = bench()
    input.appendCreatorDraft('prompt')
    input.setDraft('I revised the prompt')
    const stop = input.bindMirror(() => {}, 'stale persisted value')
    expect(input.snapshot.draft).toBe('I revised the prompt')
    stop()
    input.dispose()
  })

  it('refuses blank, submitting, and disposed drafts without changing them', () => {
    const { input } = bench()
    expect(input.appendCreatorDraft(' \n')).toBe(false)
    input.setDraft('draft')
    input.submit()
    expect(input.appendCreatorDraft('Creator')).toBe(false)
    expect(input.snapshot.draft).toBe('draft')
    input.dispose()
    expect(input.appendCreatorDraft('Creator')).toBe(false)
  })
})
