/** A taken-over Agent tab answers only its currently displayed website dialog. */
import { useState } from 'react'
import css from './DesktopBrowserPanel.module.css'

/** Bounded native dialog metadata supplied by the selected Browser tab. */
export interface NativeDialog {
  id: string
  document: number
  kind: 'alert' | 'confirm' | 'prompt'
  message: string
  defaultText?: string
}

/**
 * Keep the draft until the native decision succeeds; Agent-controlled dialogs are read-only.
 * @param props - current dialog, control ownership and acknowledged response callback.
 * @returns controls for one website dialog.
 */
export function NativeBrowserDialog({ dialog, disabled, respond }: {
  dialog: NativeDialog
  disabled: boolean
  respond: (accept: boolean, promptText?: string) => Promise<void>
}) {
  const [text, setText] = useState(dialog.defaultText ?? '')
  const [pending, setPending] = useState(false)
  const [error, setError] = useState<string>()
  const answer = async (accept: boolean) => {
    if (disabled || pending) return
    setPending(true)
    setError(undefined)
    try { await respond(accept, accept && dialog.kind === 'prompt' ? text : undefined) }
    catch (reason) { setError(String(reason)) }
    finally { setPending(false) }
  }
  return <section className={css.panelStatus} aria-label="Website dialog">
    <p>{dialog.kind}: {dialog.message}</p>
    {disabled ? <p>The agent is answering this dialog. Take over to dismiss it and control this tab.</p>
      : <form className={css.nativeBrowserAddress} onSubmit={(event) => { event.preventDefault(); void answer(true) }}>
        {dialog.kind === 'prompt' && <input data-hydra-control="field" aria-label="Website prompt response"
          value={text} maxLength={4096} disabled={pending} onChange={(event) => { setText(event.currentTarget.value) }} />}
        <button type="submit" data-hydra-control="action" disabled={pending}>Accept</button>
        <button type="button" data-hydra-control="action" disabled={pending} onClick={() => { void answer(false) }}>Dismiss</button>
      </form>}
    {error !== undefined && <p role="alert">{error}</p>}
  </section>
}
