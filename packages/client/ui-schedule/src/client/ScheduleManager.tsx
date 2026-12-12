/** Native Schedule manager using existing dialog, button, and form-control primitives. */
import { useEffect, useRef, useState } from 'react'
import { Button, Modal } from '@hydraharness/harness-client-ui-primitives'
import type { HostObservable, InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import type {} from '@hydraharness/harness-client-ui-conversation/client'
import type {} from '@hydraharness/harness-client-ui-sidebar/client'
import { isObject, type CatalogSnapshot, type Controller } from './api.ts'
import { createDraft, draftError, isDirty, patchOf, reviewDraft } from './draft.ts'
import type { Draft, Task, TimingKind } from './types.ts'
import type { ScheduleKey } from './locales.ts'
import css from './ScheduleManager.module.css'

/** Shared catalog and user actions supplied by the plugin owner. */
export interface ManagerInjected {
  hooks: { catalog: HostObservable<CatalogSnapshot> }
  controller: Controller
  openConversation: (id: string) => void
}

type SharedProps = InjectFace<ManagerInjected> & PropsLocale<'schedule'>
type LauncherProps = SharedProps & { sessionId?: string; wide?: boolean }

const KINDS: readonly [TimingKind, ScheduleKey][] = [
  ['after', 'kindAfter'], ['at', 'kindAt'], ['every', 'kindEvery'], ['daily', 'kindDaily'],
  ['weekly', 'kindWeekly'], ['cron', 'kindCron'], ['rrule', 'kindRrule'],
]

function ClockIcon() {
  return <svg width="16" height="16" viewBox="0 0 20 20" fill="none" aria-hidden="true"><circle cx="10" cy="10" r="7" stroke="currentColor"/><path d="M10 5v5l3 2" stroke="currentColor" strokeLinecap="round"/></svg>
}

function message(error: unknown): string { return error instanceof Error ? error.message : 'Unable to complete this request.' }
function revision(task: Task): string | null { return task.updatedAt ?? null }
function withoutDraft(drafts: Record<string, Draft>, id: string | null): Record<string, Draft> {
  return Object.fromEntries(Object.entries(drafts).filter(([key]) => key !== id))
}

function ScheduleLauncher({ sessionId, wide = true, controller, useCatalog, openConversation, t }: LauncherProps) {
  const catalog = useCatalog(value => value)
  const [open, setOpen] = useState(false)
  const [filter, setFilter] = useState('active')
  const [query, setQuery] = useState('')
  const [selected, setSelected] = useState<string | null>(null)
  const [drafts, setDrafts] = useState<Record<string, Draft>>({})
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [confirm, setConfirm] = useState<'delete' | 'clear' | null>(null)
  const [records, setRecords] = useState<Record<string, unknown>[]>([])
  const [historyOpen, setHistoryOpen] = useState(false)
  const [historyBusy, setHistoryBusy] = useState(false)
  const [before, setBefore] = useState<string | undefined>()
  const historyGeneration = useRef(0)
  const cancelRef = useRef<HTMLButtonElement>(null)
  const draft = selected === null ? undefined : drafts[selected]
  const task = catalog.tasks.find(item => item.id === selected)
  const dirty = draft !== undefined && isDirty(draft)
  const conflict = draft?.baseline != null && task !== undefined
    && revision(draft.baseline) !== revision(task)
  const missing = draft?.baseline != null && task === undefined && !catalog.loading
  const blocked = busy || task?.executionActive === true
  const invalid = draft === undefined ? null : draftError(draft)
  const rows = catalog.tasks.filter(item => (filter === 'all' || item.status === filter)
    && `${item.title}\n${item.prompt}\n${item.target.kind === 'session' ? item.target.sessionId : ''}`
      .toLocaleLowerCase().includes(query.toLocaleLowerCase()))

  useEffect(() => { if (open) void controller.refresh() }, [open, controller])
  useEffect(() => {
    if (selected !== null && draft?.baseline != null && task !== undefined
      && !isDirty(draft) && revision(draft.baseline) !== revision(task)) {
      setDrafts(current => ({ ...current, [selected]: createDraft(task) }))
    }
  }, [selected, draft, task])
  useEffect(() => { if (confirm !== null) cancelRef.current?.focus() }, [confirm])
  useEffect(() => () => { historyGeneration.current++ }, [])

  const choose = (id: string): void => {
    setSelected(id)
    setDrafts(current => current[id] !== undefined ? current : {
      ...current, [id]: createDraft(catalog.tasks.find(item => item.id === id) ?? null, sessionId),
    })
    setError(null); setNotice(null); setHistoryOpen(false); setHistoryBusy(false)
    setRecords([]); setBefore(undefined); historyGeneration.current++
  }
  const update = <K extends keyof Draft>(editing: Draft, key: K, value: Draft[K]): void => {
    setDrafts(current => ({ ...current, [editing.baseline?.id ?? 'new']: { ...editing, [key]: value } }))
    setError(null); setNotice(null)
  }
  const discard = (id: string): void => {
    setDrafts(current => withoutDraft(current, id))
    setSelected(null); setError(null); setNotice(null)
  }
  const execute = async (operation: () => Promise<unknown>, success?: string): Promise<void> => {
    setBusy(true); setError(null); setNotice(null)
    try {
      const value = await operation()
      if (isObject(value) && typeof value.code === 'string') {
        if (value.code === 'schedule_execution_pending') setNotice(t('pending'))
        else throw new Error(value.code.replaceAll('_', ' '))
      } else if (success !== undefined) setNotice(success)
    } catch (reason: unknown) { setError(message(reason)) }
    finally { setBusy(false) }
  }
  const save = (): void => {
    if (draft === undefined || invalid !== null || conflict || missing) return
    void execute(async () => {
      const patch = patchOf(draft)
      const value = draft.baseline === null
        ? await controller.mutate('create', patch)
        : await controller.mutate('edit', { id: draft.baseline.id, action: 'update', patch, expectedUpdatedAt: revision(draft.baseline) })
      if (isObject(value) && typeof value.id === 'string' && typeof value.code !== 'string') {
        setDrafts(current => withoutDraft(current, selected))
        setSelected(null)
      }
      return value
    }, t('saved'))
  }
  const loadHistory = async (older = false): Promise<void> => {
    if (task === undefined) return
    const current = ++historyGeneration.current
    setHistoryBusy(true); setError(null); setHistoryOpen(true)
    try {
      const value = await controller.read('history', { id: task.id, limit: 20, ...(older && before !== undefined ? { before } : {}) })
      if (current !== historyGeneration.current) return
      if (!isObject(value) || !Array.isArray(value.records)) throw new Error('Unable to load delivery records.')
      const items = value.records.filter(isObject)
      setRecords(previous => older ? [...previous, ...items] : items)
      setBefore(typeof value.nextBefore === 'string' ? value.nextBefore : undefined)
    } catch (reason: unknown) { if (current === historyGeneration.current) setError(message(reason)) }
    finally { if (current === historyGeneration.current) setHistoryBusy(false) }
  }
  const targetId = task?.target.kind === 'session' ? task.target.sessionId : task?.lastDelivery?.targetSessionId
  const floor = task?.deliveryFloorEndsAt !== undefined && Date.parse(task.deliveryFloorEndsAt) > Date.now()

  if (catalog.available !== true) return null

  return <>
    <Button size="sm" variant="ghost" icon={<ClockIcon />} aria-label={t('open')} title={t('title')} onClick={() =>{  setOpen(true) }}>{wide ? t('title') : null}</Button>
    <Modal open={open} onClose={() => { if (!busy) setOpen(false) }} title={t('title')} closeLabel={t('close')} className={css.dialog ?? ''}>
      <div className={css.toolbar}>
        <Button size="sm" variant="primary" disabled={busy} onClick={() =>{  choose('new') }}>{t('new')}</Button>
        <Button size="sm" disabled={busy || catalog.loading} onClick={() => { void controller.refresh() }}>{t('refresh')}</Button>
        <Button size="sm" disabled={busy || !catalog.tasks.some(item => item.status === 'ended')} onClick={() =>{  setConfirm('clear') }}>{t('clear')}</Button>
      </div>
      <div className={css.filters}>
        <select data-hydra-control="field" aria-label="Task status" value={filter} onChange={(event) =>{  setFilter(event.target.value) }}>
          <option value="active">{t('enabled')}</option><option value="paused">{t('paused')}</option><option value="ended">{t('ended')}</option><option value="all">{t('all')}</option>
        </select>
        <input type="search" data-hydra-control="field" aria-label={t('search')} placeholder={t('search')} value={query} onChange={(event) =>{  setQuery(event.target.value) }} />
      </div>
      {catalog.loading && <p role="status">{t('loading')}</p>}
      {catalog.error !== null && <p role="alert" className={css.error}>{catalog.error}</p>}
      {error !== null && <p role="alert" className={css.error}>{error}</p>}
      {notice !== null && <p role="status">{notice}</p>}
      <div className={css.columns}>
        <div className={css.list} aria-label={t('title')}>
          {!catalog.loading && rows.length === 0 && <p className={css.hint}>{t('empty')}</p>}
          {rows.map(item => <button type="button" key={item.id} className={css.row} aria-pressed={selected === item.id} disabled={busy} onClick={() =>{  choose(item.id) }}>
            <strong>{item.title}</strong><span>{t(item.status === 'active' ? 'enabled' : item.status)} · {new Date(item.scheduledAt).toLocaleString()}</span>
          </button>)}
        </div>
        {draft !== undefined && <div className={css.editor}>
          {conflict && <div role="status" className={css.warning}><p>{t('conflict')}</p><Button size="sm" onClick={() => { setDrafts(current => ({ ...current, [task.id]: reviewDraft(draft, task) })) }}>{t('review')}</Button></div>}
          {missing && <p role="status">{t('missing')}</p>}
          {task?.executionActive === true && <p role="status">{t('active')}</p>}
          <fieldset disabled={blocked} className={css.fields}>
            <label>{t('name')}<input data-hydra-control="field" maxLength={120} value={draft.title} onChange={(event) =>{  update(draft, 'title', event.target.value) }} /></label>
            <label>{t('prompt')}<textarea data-hydra-control="field" value={draft.prompt} onChange={(event) =>{  update(draft, 'prompt', event.target.value) }} /></label>
            <label>{t('timing')}<select data-hydra-control="field" value={draft.kind} onChange={(event) =>{  update(draft, 'kind', event.target.value as TimingKind) }}>{KINDS.map(([kind, key]) => <option key={kind} value={kind}>{t(key)}</option>)}</select></label>
            {(draft.kind === 'after' || draft.kind === 'every') && <label>{t('seconds')}<input type="number" data-hydra-control="field" min={draft.kind === 'every' ? 60 : 1} step="1" value={draft.seconds} onChange={(event) =>{  update(draft, 'seconds', event.target.value) }} /></label>}
            {draft.kind === 'at' && <label>{t('date')}<input type="datetime-local" data-hydra-control="field" step="0.001" value={draft.at} onChange={(event) =>{  update(draft, 'at', event.target.value) }} /></label>}
            {(draft.kind === 'daily' || draft.kind === 'weekly') && <label>{t('time')}<input type="time" data-hydra-control="field" step="0.001" value={draft.time} onChange={(event) =>{  update(draft, 'time', event.target.value) }} /></label>}
            {draft.kind === 'weekly' && <fieldset className={css.weekdays}><legend>{t('weekdays')}</legend>{['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'].map((day, index) => <label key={day}><input type="checkbox" checked={draft.weekdays.includes(index + 1)} onChange={(event) =>{  update(draft, 'weekdays', event.target.checked ? [...draft.weekdays, index + 1].sort() : draft.weekdays.filter(value => value !== index + 1)) }} />{day}</label>)}</fieldset>}
            {['daily', 'weekly', 'cron'].includes(draft.kind) && <label>{t('zone')}<input data-hydra-control="field" value={draft.zone} placeholder="Asia/Ho_Chi_Minh" onChange={(event) =>{  update(draft, 'zone', event.target.value) }} /></label>}
            {draft.kind === 'cron' && <label>{t('expression')}<input data-hydra-control="field" value={draft.expression} onChange={(event) =>{  update(draft, 'expression', event.target.value) }} /></label>}
            {draft.kind === 'rrule' && <label>{t('rule')}<textarea data-hydra-control="field" value={draft.rule} placeholder={'DTSTART;TZID=Asia/Ho_Chi_Minh:20300101T090000\nRRULE:FREQ=DAILY'} onChange={(event) =>{  update(draft, 'rule', event.target.value) }} /></label>}
            <label>{t('destination')}<select data-hydra-control="field" value={draft.destination} onChange={(event) =>{  update(draft, 'destination', event.target.value as Draft['destination']) }}>
              <option value="session">{t('current')}</option><option value="new_once">{t('reuse')}</option><option value="new">{t('each')}</option>
            </select></label>
            {draft.destination === 'session' ? <label>{t('conversation')}<input data-hydra-control="field" value={draft.sessionId} onChange={(event) =>{  update(draft, 'sessionId', event.target.value) }} /></label> : <>
              <label>{t('directory')}<input data-hydra-control="field" value={draft.cwd} onChange={(event) =>{  update(draft, 'cwd', event.target.value) }} /></label>
              <label>{t('preset')}<input data-hydra-control="field" value={draft.preset} onChange={(event) =>{  update(draft, 'preset', event.target.value) }} /></label>
            </>}
          </fieldset>
          {invalid !== null && <p className={css.hint}>{invalid}</p>}
          <div className={css.actions}>
            <Button size="sm" variant="primary" disabled={blocked || missing || conflict || !dirty || invalid !== null} onClick={save}>{busy ? t('saving') : t('save')}</Button>
            <Button size="sm" disabled={busy} onClick={() => { discard(draft.baseline?.id ?? 'new') }}>{t('discard')}</Button>
          </div>
          {task !== undefined && <>
            <p className={css.hint}>{t('previous')}: {new Date(task.scheduledAt).toLocaleString()}</p>
            {dirty && <p className={css.hint}>{t('dirty')}</p>}
            {floor && task.deliveryFloorEndsAt !== undefined && <p className={css.hint}>{t('floor')} {new Date(task.deliveryFloorEndsAt).toLocaleString()}</p>}
            <div className={css.actions}>
              <Button size="sm" disabled={blocked || dirty || conflict} onClick={() => { void execute(() => controller.mutate('edit', { id: task.id, action: 'update', patch: { active: task.status !== 'active' }, expectedUpdatedAt: revision(task) })) }}>{t(task.status === 'active' ? 'pause' : 'resume')}</Button>
              <Button size="sm" disabled={blocked || dirty || conflict || floor} onClick={() => { void execute(() => controller.mutate('run', { id: task.id })) }}>{t('run')}</Button>
              <Button size="sm" disabled={blocked || dirty || conflict} onClick={() =>{  setConfirm('delete') }}>{t('delete')}</Button>
              <Button size="sm" disabled={historyBusy} onClick={() => { void loadHistory() }}>{t('history')}</Button>
              {targetId !== undefined && <Button size="sm" onClick={() => { openConversation(targetId); setOpen(false) }}>{t('openConversation')}</Button>}
            </div>
          </>}
          {historyOpen && <section aria-label={t('history')}><h3>{t('history')}</h3><p className={css.hint}>{t('historyHint')}</p>
            {!historyBusy && records.length === 0 && <p>{t('noHistory')}</p>}
            {records.map((record, index) => <article className={css.record} key={index}>
              <time>{typeof record.scheduledAt === 'string' ? record.scheduledAt : ''}</time>
              {typeof record.prompt === 'string' && <p className={css.instruction}>{record.prompt}</p>}
              {typeof record.targetSessionId === 'string' && <Button size="sm" onClick={() =>{  openConversation(String(record.targetSessionId)) }}>{t('openConversation')}</Button>}
            </article>)}
            {before !== undefined && <Button size="sm" disabled={historyBusy} onClick={() => { void loadHistory(true) }}>{t('more')}</Button>}
          </section>}
        </div>}
      </div>
    </Modal>
    <Modal open={confirm !== null} onClose={() => { if (!busy) setConfirm(null) }} title={t(confirm === 'clear' ? 'clearTitle' : 'deleteTitle')} description={t(confirm === 'clear' ? 'clearHint' : 'deleteHint')} footer={<>
      <button type="button" data-hydra-control="field" ref={cancelRef} disabled={busy} onClick={() =>{  setConfirm(null) }}>{t('cancel')}</button>
      <Button variant="primary" disabled={busy} onClick={() => {
        const deleting = confirm
        let operation = () => controller.mutate('deleteInactive', {})
        if (deleting !== 'clear') {
          if (task === undefined) return
          operation = () => controller.mutate('edit', { id: task.id, action: 'delete', expectedUpdatedAt: revision(task) })
        }
        void execute(async () => {
          const value = await operation()
          if (!isObject(value) || typeof value.code !== 'string') { setConfirm(null); if (deleting === 'delete' && task !== undefined) discard(task.id) }
          return value
        }, t('deleted'))
      }}>{t('delete')}</Button>
    </>} />
  </>
}

/**
 * Launch the manager from a conversation, defaulting new tasks to that conversation.
 * @param props - framework Session identity, catalog hooks, and native actions.
 * @returns the header trigger and manager.
 */
export function ScheduleHeaderAction(props: PropsRuntime<'conversation.session.header.actions'> & SharedProps) {
  return <ScheduleLauncher {...props} />
}

/**
 * Launch the global manager without activating a conversation.
 * @param props - sidebar geometry, catalog hooks, and native actions.
 * @returns the sidebar trigger and manager.
 */
export function ScheduleSidebarAction(props: PropsRuntime<'sidebar.footer.action'> & SharedProps) {
  return <ScheduleLauncher {...props} />
}
