/** Archive selection and import progress contributed to General settings. */
import { useEffect, useId, useRef, useState } from 'react'
import { Button, Modal } from '@hydraharness/harness-client-ui-primitives'
import type { WorkspaceView } from '@hydraharness/harness-client-runtime/client'
import type { InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import type {} from '@hydraharness/harness-client-ui-settings/client'
import { archiveError } from './api.ts'
import type { ImportLimits, ImportProgress, ImportResult } from './types.ts'
import css from './ImportRow.module.css'

/** Import actions injected from the plugin's service scope. */
export interface ImportInjected {
  limits: (signal: AbortSignal) => Promise<ImportLimits>
  upload: (file: File, workspace: string, signal: AbortSignal, progress: (value: ImportProgress) => void) => Promise<ImportResult>
  account: (workspace: string, signal: AbortSignal, progress: (value: ImportProgress) => void) => Promise<ImportResult>
  refreshSessions: () => Promise<void>
  addWorkspace: () => Promise<WorkspaceView | null>
}

type Props = PropsRuntime<'settings.general.data.item'> & PropsLocale<'deepseekImport'> & InjectFace<ImportInjected>

function message(reason: unknown, fallback: string): string {
  return reason instanceof Error ? reason.message : fallback
}

/**
 * Render the import row and its cancellable workspace-targeted dialog.
 * @param props - framework data hooks, localized labels and Host actions.
 * @returns the settings row and controlled dialog.
 */
export function ImportRow({ limits, upload, account, refreshSessions, addWorkspace, useWorkspaces, useSessions, t }: Props) {
  const workspaces = useWorkspaces(value => value)
  const current = useSessions(value => value.current)
  const [open, setOpen] = useState(false)
  const [opening, setOpening] = useState(false)
  const [hostLimits, setLimits] = useState<ImportLimits>()
  const [file, setFile] = useState<File>()
  const [source, setSource] = useState<'archive' | 'account'>('archive')
  const [target, setTarget] = useState('')
  const [busy, setBusy] = useState(false)
  const [adding, setAdding] = useState(false)
  const [dragging, setDragging] = useState(false)
  const [progress, setProgress] = useState<ImportProgress>()
  const [error, setError] = useState<string>()
  const [notice, setNotice] = useState<string>()
  const request = useRef<AbortController>()
  const pending = useRef(false)
  const input = useRef<HTMLInputElement>(null)
  const id = useId()
  const projects = workspaces.items.filter(workspace => workspace.kind !== 'task')
  const chosen = projects.find(workspace => workspace.workspaceId === target)

  useEffect(() => () => { request.current?.abort() }, [])

  const close = (): void => {
    request.current?.abort()
    setOpen(false)
    setDragging(false)
  }
  const show = async (): Promise<void> => {
    if (pending.current) return
    pending.current = true
    const controller = new AbortController()
    request.current = controller
    setOpening(true)
    setError(undefined)
    setNotice(undefined)
    try {
      const accepted = await limits(controller.signal)
      if (controller.signal.aborted) return
      setLimits(accepted)
      setSource(accepted.account ? 'account' : 'archive')
      setProgress(undefined)
      setTarget(projects.find(workspace => current !== undefined && workspace.sessionIds.includes(current))?.workspaceId
        ?? projects.find(workspace => workspace.workspaceId === workspaces.recentWorkspaceId)?.workspaceId
        ?? projects[0]?.workspaceId ?? '')
      setOpen(true)
    } catch (reason: unknown) {
      if (!controller.signal.aborted) setError(message(reason, t('failed')))
    } finally {
      setOpening(false)
      pending.current = false
    }
  }
  const select = (candidate: File | undefined): void => {
    if (candidate === undefined || hostLimits === undefined) return
    const invalid = archiveError(candidate, hostLimits)
    setError(invalid)
    if (invalid === undefined) {
      setFile(candidate)
      setNotice(undefined)
      setProgress(undefined)
    }
  }
  const add = async (): Promise<void> => {
    setAdding(true)
    setError(undefined)
    try {
      const workspace = await addWorkspace()
      if (workspace !== null) setTarget(workspace.workspaceId)
    } catch (reason: unknown) { setError(message(reason, t('failed'))) }
    finally { setAdding(false) }
  }
  const run = async (): Promise<void> => {
    const archive = source === 'archive' ? file : undefined
    if ((source === 'archive' && archive === undefined) || chosen === undefined || pending.current || hostLimits === undefined) return
    const invalid = archive === undefined ? undefined : archiveError(archive, hostLimits)
    if (invalid !== undefined) { setError(invalid); return }
    const controller = new AbortController()
    request.current = controller
    pending.current = true
    setBusy(true)
    setProgress(undefined)
    setError(undefined)
    setNotice(undefined)
    try {
      const update = (value: ImportProgress): void => {
        if (!controller.signal.aborted) setProgress(value)
      }
      const result = await (archive !== undefined
        ? upload(archive, chosen.workspaceId, controller.signal, update)
        : account(chosen.workspaceId, controller.signal, update))
      if (!controller.signal.aborted) {
        const counts = [
          t('imported').replace('{count}', String(result.sessionIds.length)).replace('{workspace}', chosen.title),
          result.skipped.length > 0 ? t('skipped').replace('{count}', String(result.skipped.length)) : '',
          result.omittedByLimit > 0 ? t('omitted').replace('{count}', String(result.omittedByLimit)) : '',
          result.reusedExportAt === undefined ? ''
            : t('reused').replace('{time}', new Date(result.reusedExportAt).toLocaleString()),
        ]
        setNotice(counts.filter(Boolean).join(' '))
      }
    } catch (reason: unknown) {
      if (controller.signal.aborted) setNotice(t('cancelled'))
      else setError(message(reason, t('failed')))
    } finally {
      try { await refreshSessions() }
      catch (reason: unknown) { if (!controller.signal.aborted) setError(message(reason, t('failed'))) }
      setBusy(false)
      pending.current = false
    }
  }
  const blocked = busy || adding
  const status = progress?.type === 'upload'
    ? `${t('uploading')} ${Math.floor(progress.sent / progress.total * 100)}%`
    : progress?.type === 'export'
      ? t(progress.state === 'requesting' ? 'exportRequesting' : 'exportWaiting')
      : progress?.type === 'download' ? t('downloading')
        : progress?.type === 'progress' ? `${t('importing')} ${progress.done}/${progress.total}` : t('archiveReading')
  const measured = progress?.type === 'upload' ? { value: progress.sent, max: progress.total }
    : progress?.type === 'progress' ? { value: progress.done, max: progress.total || 1 }
      : progress?.type === 'download' && progress.total !== null ? { value: progress.received, max: progress.total || 1 } : {}
  return <>
    <div className={css.row}>
      <div className={css.label}>
        <div className={css.title}>{t('title')}</div>
        <p className={css.description}>{t('description')}</p>
      </div>
      <Button size="sm" variant="outline" disabled={opening || busy} onClick={() => { void show() }}>
        {opening ? t('opening') : t('import')}
      </Button>
    </div>
    {!open && error !== undefined && <p role="alert" className={css.error}>{error}</p>}
    {!open && notice !== undefined && <p role="status" className={css.status}>{notice}</p>}
    <Modal open={open} onClose={close} title={t('title')} closeLabel={t('close')}
      footer={busy
        ? <Button variant="outline" onClick={close}>{t('cancel')}</Button>
        : <><Button onClick={close}>{t('close')}</Button><Button variant="primary"
          disabled={(source === 'archive' && file === undefined) || chosen === undefined || adding} onClick={() => { void run() }}>{t('import')}</Button></>}>
      <div className={css.body}>
        {hostLimits?.account === true && <div className={css.field}>
          <label htmlFor={`${id}-source`}>{t('source')}</label>
          <select id={`${id}-source`} data-hydra-control="field" value={source} disabled={blocked}
            onChange={(event) => { setSource(event.target.value as 'archive' | 'account'); setError(undefined); setNotice(undefined) }}>
            <option value="account">{t('fromAccount')}</option>
            <option value="archive">{t('fromArchive')}</option>
          </select>
        </div>}
        {source === 'account' ? <p className={css.note}>{t('accountHint')}</p> : <div className={css.field}>
          <label htmlFor={id}>{t('file')}</label>
          <div className={`${css.drop} ${dragging ? css.dragging : ''}`}
            onDragOver={(event) => { event.preventDefault(); if (!blocked) setDragging(true) }}
            onDragLeave={() => { setDragging(false) }}
            onDrop={(event) => {
              event.preventDefault()
              setDragging(false)
              if (!blocked) select(event.dataTransfer.files[0])
            }}>
            {dragging || file === undefined ? <span>{t('drop')}</span>
              : <><span className={css.fileName}>{file.name}</span><span className={css.note}>{file.size.toLocaleString()} bytes</span></>}
            <input id={id} ref={input} type="file" accept=".zip,application/zip,application/x-zip-compressed" disabled={blocked}
              className={css.hidden} onChange={(event) => { select(event.target.files?.[0]); event.target.value = '' }} />
            <Button variant="outline" size="sm" disabled={blocked} onClick={() => { input.current?.click() }}>
              {file === undefined ? t('choose') : t('change')}
            </Button>
          </div>
        </div>}
        <div className={css.field}>
          <label htmlFor={`${id}-workspace`}>{t('workspace')}</label>
          <div className={css.workspace}>
            <select id={`${id}-workspace`} data-hydra-control="field" value={target} disabled={blocked}
              onChange={(event) => { setTarget(event.target.value) }}>
              <option value="" disabled>{workspaces.state === 'loading' ? t('loadingWorkspaces') : t('noWorkspace')}</option>
              {projects.map(workspace => <option key={workspace.workspaceId} value={workspace.workspaceId}>{workspace.title}</option>)}
            </select>
            <Button variant="outline" size="sm" disabled={blocked} onClick={() => { void add() }}>{t('addWorkspace')}</Button>
          </div>
        </div>
        {hostLimits !== undefined && <p className={css.note}>
          {t('limitNote').replace('{count}', hostLimits.maxSessions.toLocaleString())}
        </p>}
        {busy && <div role="status" aria-live="polite">
          <p className={css.status}>{status}</p>
          <progress className={css.progress} aria-label={status} {...measured} />
        </div>}
        {error !== undefined && <p role="alert" className={css.error}>{error}</p>}
        {notice !== undefined && <p role="status" className={css.status}>{notice}</p>}
      </div>
    </Modal>
  </>
}
