/** A held file resource and one cancellable, plain-text page for an expanded deliverable. */
import { useEffect, useState } from 'react'
import { sessionFileAddress } from '@hydraharness/harness-client-runtime/client'
import { Button } from '@hydraharness/harness-client-ui-primitives'
import type { DeliverablesProps } from './Deliverables.tsx'
import type { ReadTextPage, TextPageResult } from './text-preview.ts'
import css from './Deliverables.module.css'

const pageLines = 200

interface TextPreviewProps {
  sessionId: string
  path: string
  useResource: DeliverablesProps['useResource']
  readTextPage: ReadTextPage
  t: DeliverablesProps['t']
}

/**
 * Show exact text with line navigation and reset pagination when metadata changes.
 * @param props - addressed file, shared resource hook and Host read callback.
 * @returns preview status, the current line window and navigation controls.
 */
export function TextPreview({ sessionId, path, useResource, readTextPage, t }: TextPreviewProps) {
  const resource = useResource<'file'>(sessionFileAddress(sessionId, path))
  const version = resource.value?.version
  const identity = JSON.stringify([sessionId, path])
  const [navigation, setNavigation] = useState({ offset: 1, version, identity })
  const [attempt, setAttempt] = useState(0)
  const [loaded, setLoaded] = useState<{ key: string; result: TextPageResult }>()
  const offset = navigation.version === version && navigation.identity === identity ? navigation.offset : 1
  const live = resource.status === 'live'
  const requestKey = JSON.stringify([sessionId, path, version, offset, attempt])
  const result = loaded?.key === requestKey ? loaded.result : undefined
  useEffect(() => {
    if (!live) return
    const controller = new AbortController()
    void readTextPage(sessionId, path, offset, pageLines, controller.signal).then((next) => {
      if (controller.signal.aborted) return
      if (next.ok && offset > 1 && next.value.version !== version) {
        setNavigation({ offset: 1, version, identity })
        return
      }
      setLoaded({ key: requestKey, result: next })
    }).catch(() => {
      if (!controller.signal.aborted) setLoaded({ key: requestKey, result: { ok: false, failure: 'unavailable' } })
    })
    return () => { controller.abort() }
  }, [sessionId, path, version, identity, live, offset, requestKey, readTextPage])

  const value = result?.ok === true ? result.value : undefined
  const failure = result?.ok === false ? result.failure : undefined
  return <section className={css.preview} aria-label={t('preview.label', { name: path })}>
    {!live && <p role="status">{t(resource.failure?.code === 'workspace-file/not-found'
      ? 'presented.missing' : resource.status === 'loading' ? 'preview.loading' : 'preview.unavailable')}</p>}
    {live && result === undefined && <p role="status">{t('preview.loading')}</p>}
    {live && failure !== undefined && <p role="status">{t(`preview.${failure}`)}</p>}
    {live && value !== undefined && <>
      <div className={css.previewRange} role="status">{value.lines === 0 ? t('preview.empty')
        : t('preview.lines', { first: value.offset, last: value.offset + value.lines - 1 })}</div>
      {value.lines > 0 && <pre className={css.previewText} tabIndex={0}>{value.text}</pre>}
    </>}
    {live && <div className={css.actions}>
      <Button size="sm" disabled={value === undefined || offset === 1} onClick={() => {
        setNavigation({ offset: Math.max(1, offset - pageLines), version, identity })
      }}>{t('preview.previous')}</Button>
      <Button size="sm" disabled={value === undefined || value.eof} onClick={value === undefined ? undefined : () => {
        setNavigation({ offset: value.offset + value.lines, version, identity })
      }}>{t('preview.next')}</Button>
      <Button size="sm" onClick={() => { setAttempt(value => value + 1) }}>{t('preview.refresh')}</Button>
    </div>}
  </section>
}
