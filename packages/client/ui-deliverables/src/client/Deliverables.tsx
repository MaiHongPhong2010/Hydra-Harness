/** Turn-tail file declarations alongside the existing mutation summary. */
import { useEffect, useState } from 'react'
import { sessionFileAddress } from '@hydraharness/harness-client-runtime/client'
import { Button } from '@hydraharness/harness-client-ui-primitives'
import type { InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import { ProducedFiles, type ProducedFilesInjected } from './ProducedFiles.tsx'
import { basename, type DeliverablesMatch } from './turn-deliverables.ts'
import { presentedFileUrl } from '../presented.ts'
import type { createPresentedOpenController } from './present-open.ts'
import type { NS } from './locales.ts'
import { TextPreview } from './TextPreview.tsx'
import type { ReadTextPage } from './text-preview.ts'
import css from './Deliverables.module.css'

type Controller = ReturnType<typeof createPresentedOpenController>

/** Native gestures and their observable status supplied by the plugin. */
export interface DeliverablesInjected extends ProducedFilesInjected {
  hooks: ProducedFilesInjected['hooks'] & { presented: Controller['state'] }
  loadPresentedHost: Controller['loadHost']
  openPresented: Controller['open']
  readTextPage: ReadTextPage
}

/** Framework session identity, matched file facts and injected actions. */
export type DeliverablesProps = Pick<PropsRuntime<'conversation.chat.turnTail'>, 'openFile' | 'sessionId' | 'useResource'>
  & { matched: DeliverablesMatch } & PropsLocale<typeof NS> & InjectFace<DeliverablesInjected>

function FileAvailability({ address, useResource, t }: {
  address: string
  useResource: DeliverablesProps['useResource']
  t: DeliverablesProps['t']
}) {
  const resource = useResource<'file'>(address)
  if (resource.status !== 'failed' || resource.failure?.code !== 'workspace-file/not-found') return null
  return <span className={css.description} role="status">{t('presented.missing')}</span>
}

/**
 * Render final declarations without replacing the successful mutation row.
 * @param props - matched Turn data and host-acknowledged native file actions.
 * @returns the two independently sourced file groups.
 */
export function Deliverables({ matched, openFile, sessionId, t, useResource, isLoopback, useHostDescription,
  usePresented, loadPresentedHost, openPresented, readTextPage }: DeliverablesProps) {
  const [expanded, setExpanded] = useState(false)
  const [pointedFile, setPointedFile] = useState<string>()
  const [focusedFile, setFocusedFile] = useState<string>()
  const [previewFile, setPreviewFile] = useState<string>()
  const state = usePresented(value => value)
  const { host } = state
  useEffect(() => {
    if (matched.presented.length > 0 && host === null) void loadPresentedHost()
  }, [matched.presented.length, host, loadPresentedHost])
  const shown = expanded ? matched.presented : matched.presented.slice(0, 4)
  return <>
    {matched.produced.length > 0 && <ProducedFiles matched={matched.produced} openFile={openFile}
      isLoopback={isLoopback} useHostDescription={useHostDescription} t={t} />}
    {matched.presented.length > 0 && <section className={css.root} aria-label={t('presented.label')}>
      <div className={css.heading}>{t('presented.label')}</div>
      {host === null && <p role="status">{t('presented.loading')}</p>}
      {host === 'error' && <div role="status">{t('presented.hostError')}
        <Button size="sm" onClick={() => { void loadPresentedHost() }}>{t('presented.retry')}</Button></div>}
      {host !== null && host !== 'error' && <p className={css.host}>
        {t(host.available ? 'presented.destination' : 'presented.unavailable', { name: host.name })}
      </p>}
      <div className={css.files} data-presented-files-row>
        {shown.map((file) => {
          const key = presentedFileUrl(sessionId, file.seq, file.index)
          const phase = state.requests[key]
          const pending = phase === 'opening' || phase === 'revealing'
          const available = host !== null && host !== 'error' && host.available
          return <div className={css.file} key={key}
            onPointerEnter={() => { setPointedFile(key) }}
            onPointerLeave={() => { setPointedFile(undefined) }}
            onFocus={() => { setFocusedFile(key) }}
            onBlur={(event) => {
              if (!event.currentTarget.contains(event.relatedTarget)) setFocusedFile(undefined)
            }}>
            <div className={css.details}>
              <span className={css.name} title={file.path}>{basename(file.path)}</span>
              {file.description !== undefined && <span className={css.description}>{file.description}</span>}
              {previewFile !== key && (pointedFile === key || focusedFile === key) && <FileAvailability
                address={sessionFileAddress(sessionId, file.path)} useResource={useResource} t={t} />}
            </div>
            <div className={css.actions}>
              <Button size="sm" aria-label={t('preview.toggleAria', { name: file.path })}
                aria-expanded={previewFile === key} onClick={() => { setPreviewFile(value => value === key ? undefined : key) }}>
                {t(previewFile === key ? 'preview.close' : 'preview.open')}
              </Button>
              <Button size="sm" variant="outline" disabled={!available || pending}
                aria-label={t('produced.open', { name: file.path })}
                onClick={() => { void openPresented(sessionId, file.seq, file.index, 'open') }}>
                {t(phase === 'opening' ? 'presented.opening' : 'presented.open')}
              </Button>
              {host !== null && host !== 'error' && host.fileManager !== null && <Button size="sm"
                disabled={!available || pending} aria-label={t('presented.revealAria', { name: file.path })}
                onClick={() => { void openPresented(sessionId, file.seq, file.index, 'reveal') }}>
                {t(phase === 'revealing' ? 'presented.revealing' : 'produced.showInFolder')}
              </Button>}
            </div>
            {phase === 'error' && <span className={css.status} role="status">{t('presented.openError')}</span>}
            {(phase === 'opened' || phase === 'revealed') && <span className={css.status} role="status">
              {t(phase === 'opened' ? 'presented.opened' : 'presented.revealed')}
            </span>}
            {previewFile === key && <TextPreview sessionId={sessionId} path={file.path} useResource={useResource}
              readTextPage={readTextPage} t={t} />}
          </div>
        })}
      </div>
      {matched.presented.length > 4 && <Button size="sm" aria-expanded={expanded}
        onClick={() => { setExpanded(value => !value) }}>
        {t(expanded ? 'presented.collapse' : 'presented.all', { count: matched.presented.length })}
      </Button>}
    </section>}
  </>
}
