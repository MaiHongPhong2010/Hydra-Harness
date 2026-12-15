/** Shared plugin actions for the More menus around the active workspace. */

import { useCallback, useState } from 'react'
import { Button, IconEllipsisOutline16, Menu, Toast } from '@hydraharness/harness-client-ui-primitives'
import type { MenuEntry } from '@hydraharness/harness-client-ui-primitives'
import type { SnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import type {} from '@hydraharness/harness-client-ui-conversation/client'
import type {} from '@hydraharness/harness-client-ui-layout/client'
import type {} from '@hydraharness/harness-client-ui-sidebar/client'
import type { AgentPresetSettingsKey } from './locales.ts'
import css from './EntryCustomizationMenu.module.css'

/** Services captured by registration for each regional entry menu. */
export interface EntryMenuInjected {
  hooks: { entryNavigation: SnapshotStore<{ plugins: boolean }> }
  openPlugins: () => Promise<boolean>
  prepareDraft: (prompt: string) => Promise<void>
}

type SharedProps = PropsLocale<'settings.agentPreset'> & InjectFace<EntryMenuInjected>
type HeaderProps = PropsRuntime<'conversation.session.header.views.actions'>

const regions = {
  sidebar: { label: 'entrySidebar', prompt: 'entrySidebarPrompt' },
  conversation: { label: 'entryConversation', prompt: 'entryConversationPrompt' },
  rightTools: { label: 'entryRightTools', prompt: 'entryRightToolsPrompt' },
} as const

const viewPrefix = 'view:'

function EntryMenu({
  region, wide = false, foldedViews, activeViewId, selectView, useEntryNavigation, openPlugins, prepareDraft, t,
}: SharedProps & Partial<Pick<HeaderProps, 'foldedViews' | 'activeViewId' | 'selectView'>>
& { region: keyof typeof regions; wide?: boolean }) {
  const [open, setOpen] = useState(false)
  const [pending, setPending] = useState(false)
  const [failure, setFailure] = useState<AgentPresetSettingsKey>()
  const browse = useEntryNavigation(state => state.plugins)
  const close = useCallback(() => { setOpen(false) }, [])
  const clearFailure = useCallback(() => { setFailure(undefined) }, [])
  const items: MenuEntry[] = (foldedViews ?? []).map(view => ({ id: viewPrefix + view.id, label: view.label }))
  if (items.length !== 0) items.push({ type: 'separator', id: 'entry-actions' })
  if (browse) items.push({ id: 'browse', label: t('entryBrowse') })
  items.push({ id: 'create', label: t('entryCreate') })

  async function select(id: string): Promise<void> {
    close()
    if (id.startsWith(viewPrefix)) {
      selectView?.(id.slice(viewPrefix.length))
      return
    }
    setFailure(undefined)
    setPending(true)
    try {
      if (id === 'browse') {
        if (!await openPlugins()) setFailure('entryBrowseFailed')
      } else {
        await prepareDraft(t(regions[region].prompt))
      }
    } catch {
      setFailure(id === 'browse' ? 'entryBrowseFailed' : 'entryCreateFailed')
    } finally {
      setPending(false)
    }
  }

  const label = t(regions[region].label)
  const rail = region === 'sidebar' && !wide
  return <>
    <Menu open={open} onClose={close} onSelect={(id) => { void select(id) }} items={items} portal autoFocus
      align={region === 'sidebar' ? 'start' : 'end'}
      side={region === 'sidebar' ? 'top' : 'bottom'}
      selectedId={typeof activeViewId === 'string' ? viewPrefix + activeViewId : undefined}
      className={wide ? css.sidebarMenu as string : ''}
      anchor={<Button size={wide ? 'sidebar' : rail ? 'rail' : 'sm'} variant={region === 'sidebar' ? 'ghost' : 'toolbar'}
        icon={<IconEllipsisOutline16 size={rail ? 18 : 16} aria-hidden />}
        aria-label={label} aria-haspopup="menu" aria-expanded={open} disabled={pending}
        onClick={() => { setOpen(value => !value) }}>
        {wide ? <span className={css.sidebarLabel}>{label}</span> : null}
      </Button>}
    />
    {failure !== undefined && <Toast text={t(failure)} onDone={clearFailure} />}
  </>
}

/**
 * Open the shared menu below the left sidebar's existing entries.
 * @param props - sidebar geometry and menu actions.
 * @returns the sidebar trigger.
 */
export function SidebarEntryMenu(props: PropsRuntime<'sidebar.entry.actions'> & SharedProps) {
  return <EntryMenu {...props} region="sidebar" />
}

/**
 * Open the conversation menu with any folded views first.
 * @param props - folded views and menu actions.
 * @returns the conversation trigger.
 */
export function ConversationEntryMenu(props: HeaderProps & SharedProps) {
  return <EntryMenu {...props} region="conversation" />
}

/**
 * Open the shared menu from the right panel.
 * @param props - the right panel's menu actions.
 * @returns the right-tools trigger.
 */
export function RightToolsEntryMenu(props: PropsRuntime<'layout.rightTools.actions'> & SharedProps) {
  return <EntryMenu {...props} region="rightTools" />
}
