/** Strict per-session header/body content inserted into the resident conversation layout. */

import { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import clsx from 'clsx'
import type { SessionId, SessionListState, SessionSummary } from '@hydraharness/harness-client-runtime/client'
import { conversationVersions } from '@hydraharness/harness-client-runtime/client'
import { IconChevronDownOutline14, IconChevronLeftOutline14, IconChevronRightOutline14 } from '@hydraharness/harness-client-ui-primitives'
import { PromptVersionMenu } from '../chat/PromptVersionMenu.tsx'
import { useVersionNavigation } from '../chat/useVersionNavigation.ts'
import type {
  ConversationSessionHeaderSlotProps, ConversationSessionSlotProps,
} from '../contract/slots.ts'
import type { ViewTab } from '../contract/views.ts'
import css from './ConversationRoot.module.css'

/** Full props composed from the strict session body contract. */
export type ConversationSessionProps = ConversationSessionSlotProps

/** Full props composed from the strict session header contract. */
export type ConversationSessionHeaderProps = ConversationSessionHeaderSlotProps

interface Breadcrumb {
  readonly id: SessionId
  readonly displayTitle: string
  readonly subagent: boolean
}

const DEFAULT_VIEW_ID = 'chat'

/** Resolve by id and keep stale persisted selections on the stable Chat fallback. */
function resolveActiveView(tabs: readonly ViewTab[], selectedId: string | null): ViewTab | undefined {
  const requestedId = selectedId ?? DEFAULT_VIEW_ID
  return tabs.find(view => view.id === requestedId)
    ?? tabs.find(view => view.id === DEFAULT_VIEW_ID)
}

function deriveAncestry(list: SessionListState, id: SessionId): readonly Breadcrumb[] {
  const chain: Breadcrumb[] = []
  const seen = new Set<SessionId>()
  let cursor: SessionId | undefined = id
  while (cursor !== undefined) {
    if (seen.has(cursor)) break
    seen.add(cursor)
    const summary: SessionSummary | undefined = list.byId[cursor]
    if (summary === undefined) break
    chain.unshift({
      id: summary.id,
      displayTitle: summary.displayTitle,
      subagent: summary.origin === 'subagent',
    })
    if (summary.origin !== 'subagent') break
    cursor = summary.parentId
  }
  return chain
}

function equalBreadcrumbs(left: readonly Breadcrumb[], right: readonly Breadcrumb[]): boolean {
  return left.length === right.length
    && left.every((item, index) => {
      const other = right.at(index)
      return other !== undefined && item.id === other.id && item.displayTitle === other.displayTitle
    })
}

/**
 * Renders Session header chrome above the resident conversation scrollport.
 * @param props - Strict Session store, view ledger, navigation, render, and locale shares.
 * @returns the hidden blank-session header or visible title and tabs.
 */
export function ConversationSessionHeader({
  sessionId, useSession, useSessions, useStore, actions,
  renderSlot, views, open, openVersion, referenceVersion, t,
}: ConversationSessionHeaderProps) {
  useSyncExternalStore(views.subscribe, views.version)
  const tabs = views.list()
  const selectedId = useStore(s => s.view)
  const active = resolveActiveView(tabs, selectedId)
  const ancestry = useSessions(s => deriveAncestry(s, sessionId), equalBreadcrumbs)
  const versions = useSessions(s => conversationVersions(s, sessionId), (a, b) =>
    a.length === b.length && a.every((version, index) => version.id === b[index]?.id
      && version.revision === b[index].revision && version.selected === b[index].selected))
  const versionIndex = versions.findIndex(version => version.selected === true || version.id === sessionId)
  const select = openVersion ?? ((id: (typeof versions)[number]['id']) => { open(id as SessionId) })
  const navigation = useVersionNavigation(select)
  const canReference = useSessions(list => list.byId[sessionId]?.versionState !== undefined)
  const previousVersion = versions[versionIndex - 1]
  const nextVersion = versions[versionIndex + 1]
  const composerPhase = useSession(s => s.composerPhase)
  const blank = useSession(s => s.blank)
  const hideChrome = blank && composerPhase === 'blank'
  const hasViewActions = views.hasActions?.() ?? false
  const tabRow = useRef<HTMLDivElement>(null)
  const viewActions = useRef<HTMLDivElement>(null)
  const [rowWidth, setRowWidth] = useState<number>()
  const [actionWidth, setActionWidth] = useState(0)
  useEffect(() => {
    const row = tabRow.current
    const controls = viewActions.current
    if (!hasViewActions || row === null || controls === null || typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const width = entry.borderBoxSize[0]?.inlineSize ?? entry.contentRect.width
        if (entry.target === row) setRowWidth(width)
        if (entry.target === controls) setActionWidth(width)
      }
    })
    observer.observe(row, { box: 'border-box' })
    observer.observe(controls, { box: 'border-box' })
    return () => { observer.disconnect() }
  }, [hasViewActions, hideChrome])
  // Labels occupy at most 88px; 36px spacing and the rendered action width bound the visible cells.
  const visibleLimit = hasViewActions && actionWidth > 0 && rowWidth !== undefined
    ? Math.max(1, Math.floor((rowWidth - actionWidth - 8) / 124))
    : tabs.length
  const preferredTabs = visibleLimit < tabs.length
    ? [...tabs.filter(tab => tab.id === DEFAULT_VIEW_ID), ...tabs.filter(tab => tab.id !== DEFAULT_VIEW_ID)]
    : tabs
  const visibleTabs = preferredTabs.slice(0, visibleLimit)
  const visibleIds = new Set(visibleTabs.map(tab => tab.id))
  const foldedViews = tabs.filter(tab => !visibleIds.has(tab.id))

  return (
    <header
      className={clsx(css.header, hideChrome && css.headerHidden)}
      aria-hidden={hideChrome || undefined}
    >
      {!hideChrome && (
        <>
          <div className={css.titleRow}>
            <div className={css.titleCluster}>
              <nav className={css.crumbs} aria-label={t('session.hierarchy')}>
                {ancestry.map((summary, index) => {
                  const last = index === ancestry.length - 1
                  const title = (
                    <button
                      type="button"
                      className={clsx(
                        css.crumb,
                        summary.subagent && css.crumbSubagent,
                        last && css.crumbCurrent,
                      )}
                      disabled={last}
                      onClick={() => { open(summary.id) }}
                    >
                      {summary.displayTitle}
                    </button>
                  )
                  const lineage = last || summary.subagent
                  const lineageOwner = {
                    lineageSessionId: summary.id,
                    displayTitle: summary.displayTitle,
                    ...last ? {} : { openTitle: () => { open(summary.id) } },
                  }
                  return (
                    <span key={summary.id} className={css.crumbSeg}>
                      {index > 0 && <span className={css.crumbSep}>/</span>}
                      {lineage
                        ? summary.subagent
                          ? renderSlot(
                            'conversation.session.header.lineage',
                            lineageOwner,
                            { fallback: title },
                          )
                          : (
                            <>
                              {title}
                              {renderSlot(
                                'conversation.session.header.lineage',
                                lineageOwner,
                                { fallback: null },
                              )}
                            </>
                          )
                        : title}
                    </span>
                  )
                })}
                {ancestry.length === 0 && <span className={css.crumbCurrent}>{sessionId}</span>}
              </nav>
              <div className={css.headerActions}>
                {renderSlot('conversation.session.header.actions', {})}
              </div>
            </div>
            <div className={css.headerUtilities}>
              {renderSlot('conversation.session.header.utilities', {})}
            </div>
          </div>
          {versions.length > 1 && (
            <nav className={css.versions} aria-label={t('message.versions')}>
              <button type="button" aria-label={t('message.previousVersion')} disabled={navigation.pending || previousVersion === undefined}
                onClick={() => { if (previousVersion !== undefined) void navigation.navigate(previousVersion.id) }}>
                <IconChevronLeftOutline14 />
              </button>
              <PromptVersionMenu versions={versions} sessionId={sessionId} openVersion={id => navigation.navigate(id)}
                referenceVersion={canReference ? referenceVersion : undefined} t={t}
                disabled={navigation.pending} className={css.versionPicker}>
                <span aria-live="polite">{t('message.version', { version: String(versionIndex + 1) })}</span>
                {nextVersion === undefined && <span className={css.versionCount}>{t('message.latestVersion')}</span>}
                <span className={css.versionCount}>{versionIndex + 1}/{versions.length}</span>
                <IconChevronDownOutline14 />
              </PromptVersionMenu>
              <button type="button" aria-label={t('message.nextVersion')} disabled={navigation.pending || nextVersion === undefined}
                onClick={() => { if (nextVersion !== undefined) void navigation.navigate(nextVersion.id) }}>
                <IconChevronRightOutline14 />
              </button>
              {navigation.error !== null && <span role="alert">{navigation.error}</span>}
            </nav>
          )}
          {(tabs.length > 1 || hasViewActions) && (
            <div ref={tabRow} className={css.tabs}>
              <div className={css.viewTabs} role="tablist">
                {visibleTabs.map(viewTab => (
                  <button
                    key={viewTab.id}
                    type="button"
                    role="tab"
                    aria-selected={viewTab.id === active?.id}
                    className={clsx(css.tab, viewTab.id === active?.id && css.tabActive)}
                    onClick={() => { actions.setView(viewTab.id) }}
                  >
                    <span className={css.tabLabel} title={viewTab.label}>{viewTab.label}</span>
                  </button>
                ))}
              </div>
              <div ref={viewActions} className={css.viewActions}>
                {renderSlot('conversation.session.header.views.actions', {
                  foldedViews,
                  activeViewId: active?.id ?? null,
                  selectView: actions.setView,
                })}
              </div>
            </div>
          )}
        </>
      )}
    </header>
  )
}

/**
 * Renders the active Session view inside the resident scrollport and keeps
 * the input draft mirrored while blank Hero chrome is visible.
 * @param props - Strict Session input/store, view ledger, and render shares.
 * @returns the active view area, or null while the Session remains blank.
 */
export function ConversationSession({
  sessionId, useSession, inputActions, useStore, actions,
  renderSlot, views, bindDraftMirror, releaseSessionImages,
}: ConversationSessionProps) {
  useSyncExternalStore(views.subscribe, views.version)
  const tabs = views.list()
  const selectedId = useStore(s => s.view)
  const active = resolveActiveView(tabs, selectedId)
  const composerPhase = useSession(s => s.composerPhase)
  const blank = useSession(s => s.blank)
  const storedDraft = useStore(s => s.draft)
  // `?? null`: persisted snapshots from before the inspect field rehydrate without it.
  const inspect = useStore(s => s.inspect ?? null)

  useEffect(() => {
    const unmirror = bindDraftMirror(actions.setDraft, storedDraft)
    return () => { unmirror() }
    // Mount-only (deps pinned to inputActions): later store writes come from
    // the machine mirror, not this seed effect.
  }, [inputActions])

  useEffect(() => () => {
    releaseSessionImages(sessionId)
  }, [releaseSessionImages, sessionId])

  if (blank && composerPhase === 'blank') return null
  return (
    <div className={css.viewArea}>
      {active !== undefined && renderSlot('conversation.view', {
        inspect,
        onInspectDone: () => { actions.setInspect(null) },
      }, { only: active.id })}
    </div>
  )
}
