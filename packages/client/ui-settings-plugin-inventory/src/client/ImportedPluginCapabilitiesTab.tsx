import { useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react'
import type { ImportedPluginSnapshot, SkillEntry } from '@hydraharness/harness-api-remotes/client'
import { Button, Modal } from '@hydraharness/harness-client-ui-primitives'
import type { HostObservable, InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import { groupByOwner, matchesQuery } from './marketplace-owner.ts'
import css from './PluginInventorySettingsTab.module.css'

/** Imported capability groups with separate settings ownership. */
export type ImportedPluginCapability = 'skills' | 'hooks'

/** Session-scoped native skill catalog supplied by the client runtime. */
export interface NativeSkillControls {
  /** Read the current session's user-invocable skills, if a session is selected. */
  list: () => Promise<{ readonly sessionId?: string; readonly skills: readonly SkillEntry[] }>
  /** Current-session selection, so a retained Skills tab refreshes after navigation. */
  currentSession?: HostObservable<{ readonly current: string | undefined }>
}

const EMPTY_CURRENT_SESSION_SNAPSHOT = { current: undefined }
const EMPTY_CURRENT_SESSION: HostObservable<{ readonly current: string | undefined }> = {
  getSnapshot: () => EMPTY_CURRENT_SESSION_SNAPSHOT,
  subscribe: () => () => {},
}

/** Remote controls shared by the Skills and Hooks tabs. */
export interface ImportedPluginCapabilitiesTabInjected {
  list: () => Promise<ImportedPluginSnapshot>
  capability: ImportedPluginCapability
  nativeSkills?: NativeSkillControls
  trust?: (identity: string, review?: { version: string; digest: string }) => Promise<ImportedPluginSnapshot>
  untrust?: (identity: string) => Promise<ImportedPluginSnapshot>
}

/** Props assembled by the settings tab slot. */
export type ImportedPluginCapabilitiesTabProps =
  PropsRuntime<'settings.plugins.tab'>
  & PropsLocale<'settings.pluginInventory'>
  & InjectFace<ImportedPluginCapabilitiesTabInjected>

type ViewState =
  | { readonly status: 'loading' }
  | { readonly status: 'error' }
  | { readonly status: 'ready'; readonly snapshot: ImportedPluginSnapshot }

type PluginEntry = ImportedPluginSnapshot['plugins'][number]

/** The Office catalog includes the tool identifiers the model uses when loading the skill. */
function skillDescription(skill: SkillEntry, t: ImportedPluginCapabilitiesTabProps['t']): string {
  if (skill.name !== 'office') return skill.description
  return skill.description
    .replace(/\bdocument_render\b/g, () => t('officeRender'))
    .replace(/\bdocument_convert\b/g, () => t('officeConvert'))
    .replace(/\bdocument_recalculate\b/g, () => t('officeRecalculate'))
}

function sameHookReview(reviewed: PluginEntry, current: PluginEntry): boolean {
  return reviewed.identity === current.identity
    && reviewed.version === current.version
    && reviewed.pluginRoot === current.pluginRoot
    && reviewed.hookDefinitionDigest === current.hookDefinitionDigest
    && reviewed.hooks.length === current.hooks.length
    && reviewed.hooks.every((hook, index) => hook === current.hooks[index])
    && reviewed.source.kind === current.source.kind
    && reviewed.source.source === current.source.source
    && reviewed.source.sourceId === current.source.sourceId
    && reviewed.source.ref === current.source.ref
    && reviewed.source.path === current.source.path
    && reviewed.source.marketplace === current.source.marketplace
    && current.hookTrustState === 'pending'
}

/** Render skills or hooks away from their owning plugin bundle card. */
export function ImportedPluginCapabilitiesTab(
  { active, capability, list, nativeSkills, query, trust, untrust, t }: ImportedPluginCapabilitiesTabProps,
): ReactNode {
  const [request, setRequest] = useState(0)
  const [state, setState] = useState<ViewState>({ status: 'loading' })
  const [nativeState, setNativeState] = useState<
    | { readonly status: 'unavailable' }
    | { readonly status: 'loading' }
    | { readonly status: 'error' }
    | { readonly status: 'ready'; readonly snapshot: { readonly sessionId?: string; readonly skills: readonly SkillEntry[] } }
  >(nativeSkills === undefined ? { status: 'unavailable' } : { status: 'loading' })
  const [mutating, setMutating] = useState<string>()
  const [mutationFailed, setMutationFailed] = useState(false)
  const [reviewed, setReviewed] = useState<PluginEntry>()
  const [reviewChanged, setReviewChanged] = useState(false)
  const reviewEpoch = useRef(0)
  const currentSession = nativeSkills?.currentSession ?? EMPTY_CURRENT_SESSION
  const currentSessionId = useSyncExternalStore(
    listener => currentSession.subscribe(listener),
    () => currentSession.getSnapshot(),
    () => currentSession.getSnapshot(),
  ).current

  useEffect(() => {
    if (!active) {
      setReviewed(undefined)
      return undefined
    }
    let current = true
    setState({ status: 'loading' })
    void list().then(
      (snapshot) => { if (current) setState({ status: 'ready', snapshot }) },
      () => { if (current) setState({ status: 'error' }) },
    )
    return () => { current = false; ++reviewEpoch.current }
  }, [active, list, request])

  useEffect(() => {
    if (capability !== 'skills' || nativeSkills === undefined) {
      setNativeState({ status: 'unavailable' })
      return undefined
    }
    if (!active) return undefined
    let current = true
    setNativeState({ status: 'loading' })
    void nativeSkills.list().then(
      (snapshot) => { if (current) setNativeState({ status: 'ready', snapshot }) },
      () => { if (current) setNativeState({ status: 'error' }) },
    )
    return () => { current = false }
  }, [active, capability, currentSessionId, nativeSkills, request])

  const mutate = (identity: string, action: (value: string) => Promise<ImportedPluginSnapshot>): void => {
    setMutating(identity)
    setMutationFailed(false)
    void action(identity).then(
      (snapshot) => { setMutationFailed(false); setState({ status: 'ready', snapshot }) },
      () => { setMutationFailed(true); setRequest(value => value + 1) },
    ).finally(() => { setMutating(undefined) })
  }

  const closeReview = (): void => {
    if (mutating !== undefined) return
    setReviewed(undefined)
    setMutationFailed(false)
  }

  const confirmTrust = (): void => {
    if (reviewed === undefined || trust === undefined || mutating !== undefined) return
    const epoch = reviewEpoch.current
    setMutating(reviewed.identity)
    setMutationFailed(false)
    void (async () => {
      const latest = await list()
      if (epoch !== reviewEpoch.current) return
      setState({ status: 'ready', snapshot: latest })
      const current = latest.plugins.find(plugin => plugin.identity === reviewed.identity)
      if (current === undefined || !sameHookReview(reviewed, current)) {
        setReviewed(undefined)
        setReviewChanged(true)
        return
      }
      const snapshot = reviewed.hookDefinitionDigest === undefined
        ? await trust(reviewed.identity)
        : await trust(reviewed.identity, { version: reviewed.version, digest: reviewed.hookDefinitionDigest })
      if (epoch !== reviewEpoch.current) return
      setState({ status: 'ready', snapshot })
      setReviewed(undefined)
    })().catch(() => {
      if (epoch !== reviewEpoch.current) return
      setMutationFailed(true)
    }).finally(() => { setMutating(undefined) })
  }

  // Only the skills catalog renders as its own tab and carries a heading; the
  // hooks catalog stacks below the user's own records inside the merged Hooks
  // tab, so it renders its rows bare — the tab itself is the label.
  const title = capability === 'skills' ? t('skillsTab') : undefined
  const rows = state.status === 'ready'
    ? state.snapshot.plugins.filter(plugin => capability === 'skills' ? plugin.skills.length > 0 : plugin.hooks.length > 0)
    : []
  const normalizedQuery = query.trim().toLocaleLowerCase()
  const matching = rows.filter(plugin => matchesQuery(
    [plugin.name, plugin.identity, ...(capability === 'skills' ? plugin.skills : plugin.hooks)],
    normalizedQuery,
  ))
  const groups = groupByOwner(matching, plugin => plugin.source.marketplace ?? plugin.source.source)
  const total = groups.reduce((sum, group) => sum + group.items.length, 0)
  const importedSkillNames = new Set(state.status === 'ready'
    ? state.snapshot.plugins.flatMap(plugin => plugin.skills)
    : [])
  const nativeMatching = nativeState.status === 'ready'
    ? nativeState.snapshot.skills
      .filter(skill => !importedSkillNames.has(skill.name))
      .map(skill => ({ skill, description: skillDescription(skill, t) }))
      .filter(({ skill, description }) => matchesQuery([
        skill.name, description, skill.description, ...(skill.whenToUse === undefined ? [] : [skill.whenToUse]),
      ], normalizedQuery))
    : []
  const nativeTotal = nativeState.status === 'ready'
    ? nativeState.snapshot.skills.filter(skill => !importedSkillNames.has(skill.name)).length
    : 0
  const nativeSkillCount = nativeState.status === 'ready' ? nativeState.snapshot.skills.length : 0

  return (
    <div className={css.section} aria-busy={state.status === 'loading' || mutating !== undefined}>
      {title === undefined ? null : (
        <div className={css.catalogHeading}><h3>{title}</h3>{state.status === 'ready' ? <span>{total}</span> : null}</div>
      )}
      {mutationFailed && reviewed === undefined ? <p className={css.failure} role="alert">{t('importedPluginMutationError')}</p> : null}
      {reviewChanged ? <p className={css.failure} role="alert">{t('importedHookReviewChanged')}</p> : null}
      {state.status === 'loading' ? <p className={css.status}>{t('loading')}</p> : null}
      {state.status === 'error' ? <div className={css.failure}><p role="alert">{t('importedPluginLoadError')}</p><button type="button" onClick={() => { setRequest(value => value + 1) }}>{t('retry')}</button></div> : null}
      {state.status === 'ready' && rows.length === 0 ? <p className={css.status}>{capability === 'skills' ? t('importedPluginNoSkills') : t('importedPluginNoHooks')}</p> : null}
      {state.status === 'ready' && rows.length > 0 && total === 0 ? <p className={css.status}>{t('emptySearch')}</p> : null}
      {capability === 'skills' ? (
        <section className={css.marketplaceGroup} aria-label={t('nativeSkillsTitle')}>
          <h4 className={css.marketplaceGroupHeading}>{t('nativeSkillsTitle')}</h4>
          {nativeState.status === 'unavailable' ? <p className={css.status}>{t('nativeSkillsUnavailable')}</p> : null}
          {nativeState.status === 'loading' ? <p className={css.status}>{t('nativeSkillsLoading')}</p> : null}
          {nativeState.status === 'error' ? <div className={css.failure}><p role="alert">{t('nativeSkillsLoadError')}</p><button type="button" onClick={() => { setRequest(value => value + 1) }}>{t('retry')}</button></div> : null}
          {nativeState.status === 'ready' && nativeState.snapshot.sessionId === undefined ? <p className={css.status}>{t('nativeSkillsNoSession')}</p> : null}
          {nativeState.status === 'ready' && nativeState.snapshot.sessionId !== undefined && nativeSkillCount === 0 ? <p className={css.status}>{t('nativeSkillsEmpty')}</p> : null}
          {nativeState.status === 'ready' && nativeSkillCount > 0 && nativeTotal > 0 && nativeMatching.length === 0 ? <p className={css.status}>{t('nativeSkillsEmptySearch')}</p> : null}
          {nativeMatching.length > 0 ? (
            <ul className={`${css.cards} ${css.importedCards}`}>
              {nativeMatching.map(({ skill, description }) => (
                <li className={css.card} key={skill.name}>
                  <div className={css.nativeSkill}>
                    <strong>{skill.name}</strong>
                    <p className={css.skillDescription}>{description}</p>
                    {skill.whenToUse === undefined ? null : <p className={css.status}>{skill.whenToUse}</p>}
                  </div>
                </li>
              ))}
            </ul>
          ) : null}
        </section>
      ) : null}
      {groups.map(group => (
        <section className={css.marketplaceGroup} key={group.owner} aria-label={group.owner}>
          <h4 className={css.marketplaceGroupHeading}>{group.owner}</h4>
          <ul className={`${css.cards} ${css.importedCards}`}>
            {group.items.map(plugin => (
              <li className={css.card} key={plugin.identity}>
                <div className={css.importedPlugin}>
                  <div className={css.importedPluginHeader}>
                    <strong>{plugin.name}</strong>
                    {capability === 'hooks' ? <span className={css.configTag} data-enabled={plugin.hookTrustState === 'trusted'}>{plugin.hookTrustState === 'pending' ? t('importedPluginPendingTrust') : t('importedPluginTrusted')}</span> : null}
                  </div>
                  <code>{plugin.identity}</code>
                  {capability === 'skills' ? <ul>{plugin.skills.map(skill => <li key={skill}>{skill}</li>)}</ul> : (
                    <>
                      <ul>{plugin.hooks.map(hook => <li key={hook}>{hook}</li>)}</ul>
                      {plugin.hookTrustState === 'pending' && trust !== undefined ? <Button variant="outline" size="sm" disabled={mutating !== undefined} onClick={() => { setReviewed(plugin); setReviewChanged(false); setMutationFailed(false) }}>{t('importedPluginTrust')}</Button> : null}
                      {plugin.hookTrustState === 'trusted' && untrust !== undefined ? <Button variant="outline" size="sm" disabled={mutating !== undefined} onClick={() => { mutate(plugin.identity, untrust) }}>{t('importedPluginUntrust')}</Button> : null}
                    </>
                  )}
                </div>
              </li>
            ))}
          </ul>
        </section>
      ))}
      <Modal
        open={active && reviewed !== undefined}
        onClose={closeReview}
        title={t('importedHookReviewTitle')}
        closeLabel={t('importedHookReviewClose')}
        description={t('importedHookReviewWarning')}
        footer={(
          <>
            <Button variant="outline" disabled={mutating !== undefined} onClick={closeReview}>{t('importedHookReviewCancel')}</Button>
            <Button variant="primary" disabled={mutating !== undefined} onClick={confirmTrust}>
              {mutating === undefined ? t('importedHookReviewConfirm') : t('importedHookReviewConfirming')}
            </Button>
          </>
        )}
      >
        {reviewed === undefined ? null : (
          <>
            <p className={css.status}>{t('importedHookReviewInstructions')}</p>
            <table className={`${css.detailTable} ${css.hookReviewTable}`}>
              <tbody>
                <tr><th scope="row">{t('nameColumn')}</th><td>{reviewed.name}</td></tr>
                <tr><th scope="row">{t('versionColumn')}</th><td>{reviewed.version}</td></tr>
                <tr><th scope="row">{t('sourceColumn')}</th><td><code>{reviewed.source.marketplace ?? reviewed.source.source}</code></td></tr>
                <tr><th scope="row">{t('importedHookReviewFolder')}</th><td><code>{reviewed.pluginRoot}</code></td></tr>
                <tr><th scope="row">{t('importedHookReviewDefinitions')}</th><td><ul>{reviewed.hooks.map(hook => <li key={hook}><code>{hook}</code></li>)}</ul></td></tr>
                {reviewed.hookDefinitionDigest === undefined ? null : (
                  <tr><th scope="row">{t('importedHookReviewDigest')}</th><td><code>{reviewed.hookDefinitionDigest}</code></td></tr>
                )}
              </tbody>
            </table>
            {mutationFailed ? <p className={css.failure} role="alert">{t('importedPluginMutationError')}</p> : null}
          </>
        )}
      </Modal>
    </div>
  )
}
