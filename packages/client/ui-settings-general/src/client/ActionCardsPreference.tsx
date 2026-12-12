/** Live preference for future personalized recommendations. */
import { PreferenceRow } from '@hydraharness/harness-client-ui-primitives'
import type { SettingsScopeSnapshot } from '@hydraharness/harness-client-runtime/client'
import type { HostObservable, InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'

/** Accepted action-cards settings served by the Host. */
export interface ActionCardsSettings {
  enabled: boolean
}

/** The settings owner supplies accepted values and its revision-checked write. */
export interface ActionCardsPreferenceInjected {
  save: (enabled: string | boolean) => Promise<void>
  hooks: { recommendations: HostObservable<SettingsScopeSnapshot<ActionCardsSettings>> }
}

type Props = PropsRuntime<'settings.general.general.item'> & PropsLocale<'settings'> & InjectFace<ActionCardsPreferenceInjected>

/**
 * Render the recommendation preference only while its namespace is served.
 * @param props - accepted settings, mutation, and localized labels.
 * @returns the recommendation switch or no row when unavailable.
 */
export function ActionCardsPreference({ useRecommendations, save, t }: Props) {
  const state = useRecommendations(value => value)
  if (state.status !== 'ready' || state.value === undefined) return null
  return <PreferenceRow title={t('recommendations.title')} description={t('recommendations.description')}
    value={state.value.enabled} disabled={!state.writable} onChange={save}
    savingLabel={t('recommendations.saving')} appliesLabel={t('recommendations.saved')} />
}
