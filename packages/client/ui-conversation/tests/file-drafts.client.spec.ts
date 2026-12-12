/** Ordinary-file ids follow the existing input admission transaction. */
import { describe, expect, it, vi } from 'vitest'
import type { ClientContext } from '@hydraharness/harness-client-runtime/client'
import type { InputTriggerController, SubmitOutcome } from '@hydraharness/harness-client-ui-input-trigger/client'
import { SessionInputShell } from '../src/client/input/facade.ts'
import type { DraftAttachmentId } from '../src/client/input/contract.ts'

const first = 'file-1' as DraftAttachmentId
const second = 'file-2' as DraftAttachmentId
const commandImages = {
  serialize: async () => [], release: () => {}, unsupportedNotice: () => 'Images unavailable',
}

describe('ordinary-file input drafts', () => {
  it('keeps file ids after failure, preserves mode, and clears only admitted ids', async () => {
    let settle!: (outcome: SubmitOutcome) => void
    const sink = vi.fn(() => new Promise<SubmitOutcome>((resolve) => { settle = resolve }))
    const shell = new SessionInputShell({ actx: {} as ClientContext, defaultSink: sink, commandImages })
    shell.addFiles([first])
    shell.submit('steer')
    shell.submit('steer')
    expect(sink).toHaveBeenCalledTimes(1)
    expect(sink).toHaveBeenCalledWith('', [], 'steer', expect.any(AbortSignal), [], [first])
    settle({ kind: 'error' })
    await Promise.resolve()
    expect(shell.snapshot.fileIds).toEqual([first])
    shell.submit('queue')
    shell.addFiles([second])
    settle({ kind: 'success' })
    await vi.waitFor(() => { expect(shell.snapshot.fileIds).toEqual([second]) })
    shell.pruneFiles([first])
    expect(shell.snapshot.fileIds).toBeUndefined()
    shell.dispose()
  })

  it('blocks claimed and newly adjudicated commands without executing or dropping attached files', async () => {
    const submit = vi.fn(async (): Promise<SubmitOutcome> => ({ kind: 'success' }))
    const sink = vi.fn()
    const claim = { token: '/review', images: true, submit }
    const shell = new SessionInputShell({ actx: {} as ClientContext, defaultSink: sink, commandImages })
    shell.setDraft('/rev')
    expect(shell.beginCommand(claim, { start: 0, end: 4, draftRev: shell.snapshot.draftRev })).toBe(true)
    shell.addFiles([first])
    shell.submit()
    expect(submit).not.toHaveBeenCalled()
    expect(sink).not.toHaveBeenCalled()
    expect(shell.notices.getSnapshot()?.text).toBe('File attachments are only supported for regular messages.')
    expect(shell.snapshot.fileIds).toEqual([first])
    shell.dispose()

    const inputTriggers = { adjudicate: async () => ({ claim }), track: vi.fn() } as unknown as InputTriggerController
    const unclaimed = new SessionInputShell({
      actx: {} as ClientContext, defaultSink: sink, commandImages, inputTriggers: () => inputTriggers,
    })
    unclaimed.setDraft('/review')
    unclaimed.addFiles([first])
    unclaimed.submit()
    expect(unclaimed.addFiles([second])).toBe(false)
    await vi.waitFor(() => { expect(unclaimed.notices.getSnapshot()?.level).toBe('error') })
    expect(submit).not.toHaveBeenCalled()
    expect(unclaimed.snapshot.fileIds).toEqual([first])
    unclaimed.dispose()
  })

  it('does not alter a plain legacy prompt call when no files are attached', async () => {
    const sink = vi.fn(async (): Promise<SubmitOutcome> => ({ kind: 'success' }))
    const shell = new SessionInputShell({ actx: {} as ClientContext, defaultSink: sink, commandImages })
    shell.setDraft('hello')
    shell.submit()
    await vi.waitFor(() => { expect(sink).toHaveBeenCalledWith('hello', [], 'queue', expect.any(AbortSignal)) })
    expect(shell.snapshot.fileIds).toBeUndefined()
    shell.dispose()
  })
})
