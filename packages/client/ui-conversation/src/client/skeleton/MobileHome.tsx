/** Phone home actions share the session list, project picker and editable composer. */
import { conversationRepresentatives } from '@hydraharness/harness-client-runtime/client'
import type { WorkspaceListState } from '@hydraharness/harness-client-runtime/client'
import {
  IconChecklistOutline14, IconCodeOutline16, IconEditOutline16, IconFolderClose16,
} from '@hydraharness/harness-client-ui-primitives'
import type { ConversationSlotProps } from '../contract/slots.ts'
import css from './MobileHome.module.css'

type Translate = ConversationSlotProps['t']

/**
 * Switch the visible shortcuts without changing the session or its draft.
 * @param props - Selected home view, change callback and translations.
 * @returns The phone home switcher.
 */
export function HomeSwitcher({ work, showWork, t }: {
  work: boolean
  showWork: (value: boolean) => void
  t: Translate
}) {
  return (
    <div className={css.switcher} role="group" aria-label={t('hero.home')}>
      <button type="button" aria-pressed={!work} onClick={() => { showWork(false) }}>{t('view.chat')}</button>
      <button type="button" aria-pressed={work} onClick={() => { showWork(true) }}>{t('hero.work')}</button>
    </div>
  )
}

type HomeProps = Pick<ConversationSlotProps, 't' | 'useSessions' | 'openSession'> & {
  work: boolean
  workspaces: WorkspaceListState
  picking: boolean
  pick: ConversationSlotProps['selectWorkspace']
  choose: () => void
  startDraft: ((text: string) => void) | undefined
}

const starters = [
  ['hero.plan', 'hero.planDraft', IconChecklistOutline14],
  ['hero.code', 'hero.codeDraft', IconCodeOutline16],
  ['hero.write', 'hero.writeDraft', IconEditOutline16],
] as const

/**
 * @param props - Current workspace and conversation lists with their navigation actions.
 * @returns Workspace actions, recent conversations or starters for an empty draft.
 */
export function HomeShortcuts({ t, useSessions, work, workspaces, openSession, picking, pick, choose, startDraft }: HomeProps) {
  const sessions = useSessions(state => state)
  if (workspaces.phase !== 'ready') return null
  if (work) {
    const projects = workspaces.items.filter(item => item.kind !== 'task').slice(0, 3)
    return (
      <div className={css.shortcuts} role="group" aria-label={t('hero.work')}>
        {projects.map(project => (
          <button type="button" key={project.workspaceId} disabled={picking} onClick={() => { void pick(project.workspaceId) }}>
            <IconFolderClose16 size={18} /><span>{project.title}</span>
          </button>
        ))}
        {projects.length === 0 && (
          <button type="button" onClick={choose}>
            <IconFolderClose16 size={18} /><span>{t('hero.browse')}</span>
          </button>
        )}
      </div>
    )
  }

  const visible = conversationRepresentatives(sessions, new Set(workspaces.archivedSessionIds))
  const recent = [...new Set(visible.values())]
    .filter(item => !item.blank && item.origin !== 'subagent' && item.id !== sessions.current)
    .sort((a, b) => b.updatedAt - a.updatedAt).slice(0, 3)
  if (recent.length === 0 && startDraft === undefined) return null
  return (
    <div className={css.shortcuts} role="group" aria-label={t(recent.length ? 'hero.recent' : 'hero.starters')}>
      {recent.length ? recent.map(item => (
        <button type="button" key={item.id} onClick={() => { openSession(item.id) }}>
          <svg width="18" height="18" viewBox="0 0 20 20" fill="none" aria-hidden="true"
            stroke="currentColor" strokeWidth="1.6" strokeLinejoin="round" strokeLinecap="round">
            <path d="M6 16.5 2 18l1.1-4.1A8 8 0 1 1 6 16.5Z" />
            <path d="M6.5 8.5h7m-7 3h4" />
          </svg>
          <span>{item.displayTitle}</span>
        </button>
      )) : starters.map(([label, draft, Icon]) => (
        <button type="button" key={label} onClick={() => { startDraft?.(t(draft)) }}>
          <Icon size={18} /><span>{t(label)}</span>
        </button>
      ))}
    </div>
  )
}
