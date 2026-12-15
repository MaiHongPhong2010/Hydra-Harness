/**
 * Settings shell and ownerless-copy plugin, browser half: renders the
 * `sidebar.settings` occupant — panel chrome, section navigation, and the
 * onboarding stage — and registers everything on the Settings pages that
 * belongs to no single feature: the trigger/header chrome content,
 * local-document action, General section, and `settings` dictionaries.
 * Feature-owned rows and sections stay with their features.
 * Export discipline: packages/client/AGENTS.md.
 */
import type { ClientContext } from '@hydraharness/harness-client-runtime/client'
import type { ConnectionHandle } from '@hydraharness/harness-api-remotes/client'
import { resolveSlotLabel } from '@hydraharness/harness-client-ui-slots'
// Type-only: the settings slot declarations plus the ctx.settingsScope Context
// merge. Cross-plugin collaboration goes through the service, never a value
// import (client bundle purity gate).
import type {} from '@hydraharness/harness-client-ui-settings/client'
// Type-only: pulls ctx.locale into this program.
import type {} from '@hydraharness/harness-client-locale/client'
import type {
  SettingsOnboardingStep, SettingsRootInjected, SettingsSectionRow,
} from './shell-contract.ts'
import { SettingsRoot } from './SettingsRoot.tsx'
import { CloseLabel, HeaderContent, TriggerContent } from './chrome.tsx'
import { GENERAL_GROUPS, GeneralSection } from './GeneralSection.tsx'
import type { GeneralItem } from './GeneralSection.tsx'
import { SettingsDocumentAction } from './SettingsDocumentAction.tsx'
import type { SettingsDocumentActionInjected } from './SettingsDocumentAction.tsx'
import { SettingsDocumentStore } from './settings-document-store.ts'
import { ActionCardsPreference, type ActionCardsPreferenceInjected, type ActionCardsSettings } from './ActionCardsPreference.tsx'
import { RemoteAccessLink } from './RemoteAccessLink.tsx'
import { en, type SettingsKey } from './locales.ts'

export type {
  CloseLabelProps, HeaderContentProps, TriggerContentProps,
} from './chrome.tsx'
export type {
  GeneralSectionComponentProps,
} from './GeneralSection.tsx'
export type { SettingsDocumentActionInjected, SettingsDocumentActionProps } from './SettingsDocumentAction.tsx'
export type { SettingsDocumentState } from './settings-document-store.ts'
export { SettingsDocumentStore } from './settings-document-store.ts'
export type { SettingsKey } from './locales.ts'

declare module '@hydraharness/harness-client-ui-slots' {
  interface LocaleNamespaceMap {
    /** Shell chrome + shell-owned General section copy. */
    settings: SettingsKey
  }
}

/** Dictionary namespace owned by this plugin (shell chrome + General copy). */
const NS = 'settings'

/**
 * Required services (cordis fiber inject). The target slots are declared by
 * ui-settings' apply, whose activation order relative to this one is NOT
 * constrained; registrations depend on their slots through `slots.inject()`.
 */
export const inject = ['slots', 'locale', 'connection', 'settingsScope', 'settingsNavigation']

/**
 * Register the `settings` dictionaries, the chrome content, and the General
 * section, each once its slot declaration is on the ledger.
 * @param ctx - client root context.
 */
export function apply(ctx: ClientContext): void {
  ctx.effect(() => ctx.locale.register(NS, { en }), 'ui-settings-general: dictionaries')

  // Copy freshness is framework-owned: components read the standard `t`
  // seat, and the nav label is a thunk the owner resolves per render — no
  // locale/change re-registration wiring.
  const t = ctx.locale.bind(NS)
  const connection = ctx.get('connection') as ConnectionHandle
  // The action follows the shared describe mirror, whose owning plugin
  // already refreshes it on document commits and reconnects.
  const selection = ctx.settingsScope.selection()
  const recommendations = ctx.settingsScope.bind<ActionCardsSettings>({ namespace: 'action-cards' })
  const documentController = connection.isLoopback
    ? new SettingsDocumentStore(connection.api, ctx.settingsScope.describe('selected'))
    : undefined
  const documentInjected = documentController === undefined
    ? undefined
    : (): SettingsDocumentActionInjected => ({
      controller: documentController,
      hooks: { snapshot: documentController.store },
    })
  ctx.effect(() => () => { documentController?.dispose() }, 'ui-settings-general: document action directory')
  // The settings shell: this package occupies the sidebar-owned hole and
  // declares the settings slots. Ledger → nav-row projection as an observable
  // source (uSES contract: getSnapshot returns the cached rows until the
  // ledger version moves). Labels may be locale-following thunks, so the cache
  // key includes the locale revision and subscribers ride both sources.
  let rowsVersion = -1
  let rowsRevision = -1
  let rows: readonly SettingsSectionRow[] = []
  let onboardingVersion = -1
  let onboardingSteps: readonly SettingsOnboardingStep[] = []
  let generalVersion = ''
  let generalItems: readonly GeneralItem[] = []
  const generalSource = {
    getSnapshot: (): readonly GeneralItem[] => {
      const version = `${ctx.locale.getSnapshot().revision}:${GENERAL_GROUPS.map(group => ctx.slots.getVersion(group.slot)).join(':')}`
      if (generalVersion !== version) {
        generalVersion = version
        generalItems = GENERAL_GROUPS.flatMap(group => ctx.slots.entries(group.slot).map(entry => ({
          slot: group.slot,
          // List-slot registration rejects entries without an id.
          id: entry.options.id as string,
          label: `${t(group.title)} ${resolveSlotLabel(entry.options.label) ?? ''}`,
          order: entry.options.order ?? 0,
        }))).sort((a, b) => a.order - b.order)
      }
      return generalItems
    },
    subscribe: (listener: () => void) => {
      const disposers = GENERAL_GROUPS.map(group => ctx.slots.subscribe(group.slot, listener))
      disposers.push(ctx.locale.subscribe(listener))
      return () => { for (const dispose of disposers) dispose() }
    },
  }
  const workspaceStatus: SettingsRootInjected['workspaceStatus'] = async (workspaceId) => {
    const response = await connection.api.settings.workspaceStatus({ workspaceId })
    if (!response.result.ok) throw new Error(response.result.error.message)
    return response.result.value
  }
  const trustWorkspace: SettingsRootInjected['trustWorkspace'] = async (workspaceId, trusted) => {
    const response = await connection.api.settings.setWorkspaceTrust({ workspaceId, trusted })
    if (!response.result.ok) throw new Error(response.result.error.message)
    ctx.settingsScope.refresh(workspaceId)
  }
  const shellInjected = (): SettingsRootInjected => ({
    searchCopy: { label: t('search'), empty: t('search.empty') },
    ...(connection.isLoopback ? { scope: {
      select: target => ctx.settingsScope.selectTarget(target),
      copy: {
        label: t('scope.label'), global: t('scope.global'), layer: t('scope.layer'), shared: t('scope.shared'), local: t('scope.local'),
        loading: t('scope.loading'), unavailable: t('scope.unavailable'), untrusted: t('scope.untrusted'),
        permissions: t('general.permissions'), trust: t('trust.allow'), revoke: t('scope.revoke'),
      },
    } } : {}),
    workspaceStatus,
    trustWorkspace,
    trustCopy: { title: t('trust.title'), description: t('trust.description'), allow: t('trust.allow'), cancel: t('trust.cancel') },
    hooks: {
      settingsNavigation: ctx.settingsNavigation.requests,
      settingsSelection: selection,
      generalItems: generalSource,
      sections: {
        getSnapshot: () => {
          const version = ctx.slots.getVersion('settings.section')
          const revision = ctx.locale.getSnapshot().revision
          if (version !== rowsVersion || revision !== rowsRevision) {
            rowsVersion = version
            rowsRevision = revision
            rows = ctx.slots.entries('settings.section')
              .map(e => ({
                /* v8 ignore next -- list-slot registration requires id (SlotCore rejects an entry without one) */
                id: e.options.id ?? '',
                order: e.options.order ?? 0,
                label: resolveSlotLabel(e.options.label) ?? '',
              }))
              .sort((a, b) => a.order - b.order)
          }
          return rows
        },
        subscribe: (listener) => {
          const offLedger = ctx.slots.subscribe('settings.section', listener)
          const offLocale = ctx.locale.subscribe(listener)
          return () => {
            offLedger()
            offLocale()
          }
        },
      },
      onboardingSteps: {
        getSnapshot: () => {
          const version = ctx.slots.getVersion('settings.onboarding')
          if (version !== onboardingVersion) {
            onboardingVersion = version
            onboardingSteps = ctx.slots.entries('settings.onboarding')
              .map(e => ({
                /* v8 ignore next -- list-slot registration requires id */
                id: e.options.id ?? '',
                order: e.options.order ?? 0,
              }))
              .sort((a, b) => a.order - b.order)
          }
          return onboardingSteps
        },
        subscribe: listener => ctx.slots.subscribe('settings.onboarding', listener),
      },
    },
  })
  ctx.slots.inject('sidebar.settings', () => {
    const removeShell = ctx.slots.register({
      name: 'sidebar.settings',
      children: {
        'settings.trigger': { kind: 'single', scope: 'root' },
        'settings.launcher.notifications': { kind: 'list', scope: 'root' },
        'settings.header': { kind: 'single', scope: 'root' },
        'settings.action': { kind: 'list', scope: 'root' },
        'settings.close': { kind: 'single', scope: 'root' },
        'settings.section': { kind: 'list', scope: 'root' },
        'settings.onboarding': { kind: 'list', scope: 'root' },
      },
      inject: shellInjected,
    }, SettingsRoot)
    const stopNavigation = ctx.settingsNavigation.register({
      getSnapshot: () => {
        const section = ctx.slots.entries('settings.section').some(entry => entry.options.id === 'plugins')
        const tabs = ctx.slots.entries('settings.plugins.tab')
        return {
          plugins: section && tabs.some(entry => entry.options.id === 'all'),
          connectorAccounts: section && tabs.some(entry => entry.options.id === 'connector-accounts'),
        }
      },
      subscribe: (listener) => {
        const offSections = ctx.slots.subscribe('settings.section', listener)
        const offTabs = ctx.slots.subscribe('settings.plugins.tab', listener)
        return () => { offSections(); offTabs() }
      },
    })
    return () => { stopNavigation(); removeShell() }
  })

  ctx.slots.inject('settings.trigger', () =>
    ctx.slots.register({ name: 'settings.trigger', locale: NS }, TriggerContent))
  ctx.slots.inject('settings.header', () =>
    ctx.slots.register({ name: 'settings.header', locale: NS }, HeaderContent))
  if (documentInjected !== undefined) {
    ctx.slots.inject('settings.action', () => ctx.slots.register({
      name: 'settings.action',
      id: 'open-document',
      order: 0,
      locale: NS,
      inject: documentInjected,
    }, SettingsDocumentAction))
  }
  ctx.slots.inject('settings.close', () =>
    ctx.slots.register({ name: 'settings.close', locale: NS }, CloseLabel))
  ctx.slots.inject('settings.section', () => ctx.slots.register({
    name: 'settings.section',
    id: 'general',
    order: 0,
    label: () => t('general.nav'),
    locale: NS,
    children: {
      'settings.general.permissions.item': { kind: 'list', scope: 'root' },
      'settings.general.general.item': { kind: 'list', scope: 'root' },
      'settings.general.composer.item': { kind: 'list', scope: 'root' },
      'settings.general.popout.item': { kind: 'list', scope: 'root' },
      'settings.general.notifications.item': { kind: 'list', scope: 'root' },
      'settings.general.toys.item': { kind: 'list', scope: 'root' },
      'settings.general.data.item': { kind: 'list', scope: 'root' },
    },
    inject: () => ({ hooks: { generalItems: generalSource } }),
  }, GeneralSection))
  const boot = (globalThis as { __HYDRA_BOOT__?: unknown }).__HYDRA_BOOT__
  if (location.protocol === 'https:'
    && boot !== null && typeof boot === 'object' && 'pluginEventsTransport' in boot
    && boot.pluginEventsTransport === 'websocket') {
    ctx.slots.inject('settings.general.general.item', () => ctx.slots.register({
      name: 'settings.general.general.item', id: 'remote-access', order: 90,
      label: () => t('remoteAccess'), locale: NS,
    }, RemoteAccessLink))
  }
  ctx.slots.inject('settings.general.general.item', () => {
    let remove: (() => void) | undefined
    const update = () => {
      if (recommendations.getSnapshot().status === 'ready') {
        remove ??= ctx.slots.register({
          name: 'settings.general.general.item', id: 'personalized-recommendations', order: 80,
          label: () => t('recommendations.title'), locale: NS,
          inject: (): ActionCardsPreferenceInjected => ({
            save: async (enabled) => {
              await recommendations.set('enabled', enabled)
              if (recommendations.getSnapshot().value?.enabled !== enabled) throw new Error(t('recommendations.failed'))
            },
            hooks: { recommendations },
          }),
        }, ActionCardsPreference)
      } else {
        remove?.()
        remove = undefined
      }
    }
    const stop = recommendations.subscribe(update)
    update()
    return () => { stop(); remove?.() }
  })
}
