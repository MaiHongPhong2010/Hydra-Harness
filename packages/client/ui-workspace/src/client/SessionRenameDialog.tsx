/** Shared session-title editor for sidebar and command entry points. */
import { useRef, useState } from 'react'
import { Button, Modal } from '@hydraharness/harness-client-ui-primitives'
import type { SessionId } from '@hydraharness/harness-client-runtime/client'
import type { WorkspaceBrowserProps } from './contract/slots.ts'
import css from './WorkspaceBrowser.module.css'

/**
 * Edit a title and close only after the owning Session accepts it.
 * @param props - Captured Session target, rename operation, dismissal and locale.
 * @returns The shared title editor with pending and retry states.
 */
export function SessionRenameDialog({ target, renameSession, onClose, t }: {
  target: { sessionId: SessionId; currentTitle: string }
  renameSession: (sessionId: SessionId, title: string) => Promise<void>
  onClose: () => void
  t: WorkspaceBrowserProps['t']
}) {
  const [draft, setDraft] = useState(target.currentTitle)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const composing = useRef(false)
  const close = () => { if (!busy) onClose() }
  const confirm = () => {
    if (busy || draft.trim() === '') return
    setBusy(true)
    setError(null)
    renameSession(target.sessionId, draft.trim()).then(onClose).catch((reason: unknown) => {
      setBusy(false)
      setError(reason instanceof Error ? reason.message : String(reason))
    })
  }
  return <Modal open onClose={close} closeLabel={t('close')} title={t('rename.session.title')}
    footer={<>
      <Button variant="outline" disabled={busy} onClick={close}>{t('cancel')}</Button>
      <Button variant="primary" disabled={busy || draft.trim() === ''} onClick={confirm}>{t('rename')}</Button>
    </>}>
    <input data-hydra-control="field" className={css.renameInput} value={draft}
      aria-label={t('field.sessionName')} autoFocus disabled={busy}
      onFocus={(event) => { event.target.select() }}
      onChange={(event) => { setDraft(event.target.value); setError(null) }}
      onCompositionStart={() => { composing.current = true }}
      onCompositionEnd={() => { composing.current = false }}
      onKeyDown={(event) => {
        if (event.key === 'Enter' && !composing.current) { event.preventDefault(); confirm() }
      }} />
    {error !== null && <div className={css.renameError} role="alert">{error}</div>}
  </Modal>
}
