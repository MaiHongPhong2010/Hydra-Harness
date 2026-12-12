/** Read-only task pane over the current root Session's authoritative Team projection. */
import { useMemo, useState } from 'react'
import {
  Button, IconChevronDownOutline14, IconWarningOutline16, Modal, StateDot, Tooltip,
  type StateDotState,
} from '@hydraharness/harness-client-ui-primitives'
import type { HostObservable, InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import type {} from '@hydraharness/harness-client-ui-conversation/client'
import type { TeamCapability } from './api.ts'
import type { TeamProjection, AgentTeamTaskView } from './types.ts'
import css from './TeamBoard.module.css'

/** Shared Host capability observation supplied by the Team plugin. */
export interface TeamBoardInjected {
  hooks: { capability: HostObservable<TeamCapability> }
}

type BoardProps = PropsRuntime<'conversation.session.header.actions'> & PropsLocale<'agent-team'> & InjectFace<TeamBoardInjected>
type Translate = BoardProps['t']
type VisibleTask = AgentTeamTaskView & { status: 'pending' | 'in_progress' | 'completed' }

function orderedTasks(tasks: readonly AgentTeamTaskView[]): VisibleTask[] {
  const visible = tasks.filter((task): task is VisibleTask => task.status !== 'deleted')
  return [
    ...visible.filter(task => task.status === 'in_progress'),
    ...visible.filter(task => task.status === 'pending'),
    ...visible.filter(task => task.status === 'completed').reverse(),
  ]
}

function progress(tasks: readonly VisibleTask[], t: Translate): string {
  const completed = tasks.filter(task => task.status === 'completed').length
  const active = tasks.filter(task => task.status === 'in_progress').length
  const pending = tasks.length - completed - active
  return [
    ...completed > 0 ? [t('progress.completed', { count: completed })] : [],
    ...active > 0 ? [t('progress.active', { count: active })] : [],
    ...pending > 0 ? [t('progress.pending', { count: pending })] : [],
  ].join(' · ')
}

function TaskRow({ task, rootId, subjects, expanded, toggle, t }: {
  task: VisibleTask
  rootId: string
  subjects: ReadonlyMap<string, string>
  expanded: boolean
  toggle: () => void
  t: Translate
}) {
  const blocked = task.status === 'pending' && !task.ready
  const state: StateDotState | null = blocked ? 'warning'
    : task.status === 'in_progress' ? 'ongoing' : task.status === 'completed' ? 'done' : null
  const status = blocked ? t('blocked') : t(`status.${task.status}`)
  const owner = task.ownerName ?? task.ownerId ?? t('unowned')
  const detailsId = `team-task-${rootId}-${task.id}`
  return (
    <li className={css.task} data-team-task={task.id} data-status={task.status}>
      <button type="button" data-hydra-control="action" className={css.row} aria-expanded={expanded}
        aria-controls={detailsId} onClick={toggle}>
        <span className={css.glyph} aria-hidden="true">{state === null ? <span className={css.pendingDot} /> : <StateDot state={state} />}</span>
        <span className={css.subject} title={task.subject}>{task.subject}</span>
        {task.writeScopeWarnings.length > 0 && <Tooltip label={t('writeWarnings')} delayMs={500}>
          <span className={css.warningIcon} role="img" aria-label={t('writeWarnings')}><IconWarningOutline16 /></span>
        </Tooltip>}
        <span className={css.status} title={status}>{status}</span>
        <IconChevronDownOutline14 className={css.chevron} />
      </button>
      {expanded && <section id={detailsId} aria-label={t('taskDetails', { subject: task.subject })} className={css.details}>
        {task.description !== '' && <p className={css.description}>{task.description}</p>}
        <dl className={css.facts}>
          <div><dt>{t('owner')}</dt><dd><Tooltip label={owner} delayMs={500}><span className={css.owner}>{owner}</span></Tooltip></dd></div>
          {task.blockedBy.length > 0 && <div><dt>{t('dependencies')}</dt><dd><ul>{task.blockedBy.map(id => <li key={id}>{subjects.get(id) ?? id}</li>)}</ul></dd></div>}
          {task.writeScopes.length > 0 && <div><dt>{t('writeScopes')}</dt><dd><ul>{task.writeScopes.map(scope => <li key={scope}><code>{scope}</code></li>)}</ul></dd></div>}
        </dl>
        {task.writeScopeWarnings.length > 0 && <section aria-label={t('writeWarnings')} className={css.warnings}>
          <h3>{t('writeWarnings')}</h3><ul>{task.writeScopeWarnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul>
        </section>}
      </section>}
    </li>
  )
}

function RootBoard({ sessionId, team, t }: { sessionId: string; team: TeamProjection; t: Translate }) {
  const [open, setOpen] = useState(false)
  const [expanded, setExpanded] = useState<string | null>(null)
  const tasks = useMemo(() => orderedTasks(team.tasks), [team.tasks])
  const subjects = useMemo(() => new Map(team.tasks.map(task => [task.id, task.subject])), [team.tasks])
  const summary = progress(tasks, t)
  return <>
    <Button size="sm" variant="ghost" aria-haspopup="dialog" aria-expanded={open} onClick={() => { setOpen(true) }}>{t('tasks')}</Button>
    <Modal open={open} onClose={() => { setOpen(false) }} title={t('tasks')} closeLabel={t('close')}
      className={css.dialog ?? ''} contentClassName={css.content ?? ''}>
      {summary !== '' && <p className={css.progress}>{summary}</p>}
      {team.failure !== undefined && <p role="alert" className={css.error}>{t('failure', { message: team.failure })}</p>}
      {tasks.length > 0 && <ul className={css.tasks} aria-label={t('tasks')}>
        {tasks.map(task => <TaskRow key={task.id} task={task} rootId={sessionId} subjects={subjects}
          expanded={expanded === task.id} toggle={() => { setExpanded(current => current === task.id ? null : task.id) }} t={t} />)}
      </ul>}
    </Modal>
  </>
}

/**
 * Contribute a read-only board only for the root Session whose own Team projection is enabled.
 * @param props - Session hooks and localized copy supplied by the header action slot.
 * @returns the board launcher, or nothing for children, unavailable projections and empty or disabled Teams.
 */
export function TeamBoardAction({ sessionId, useSession, useSessions, useProjection, useCapability, t }: BoardProps) {
  const available = useCapability(value => value.available)
  const addressedChild = useSession(snapshot => snapshot.subagent !== null)
  const listedChild = useSessions(state => state.byId[sessionId]?.origin === 'subagent')
  const team = useProjection('agentTeam')
  if (available !== true || addressedChild || listedChild || team === undefined || !team.enabled
    || (!team.tasks.some(task => task.status !== 'deleted') && team.failure === undefined)) return null
  return <RootBoard key={sessionId} sessionId={sessionId} team={team} t={t} />
}
