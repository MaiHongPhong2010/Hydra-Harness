/** Session-aware processing-tier and reasoning popup commands. */
import type { ModelProviderGroup, ModelSelection } from '@hydraharness/harness-api-remotes/client'
import type { ClientContext, SettingsScope } from '@hydraharness/harness-client-runtime/client'
import type { ClientSessionContext } from '@hydraharness/harness-client-ui-input-trigger/client'
import type { CommandUiContract, SelectOption } from '@hydraharness/harness-client-ui-commands/client'
import type { TranslateNS } from '@hydraharness/harness-client-ui-slots'
import type {} from '@hydraharness/harness-client-ui-settings/client'
import type {} from './service.ts'

type Tier = 'standard' | 'priority'
type CatalogModel = ModelProviderGroup['models'][number]

function choiceId(current: ModelSelection, choice: string): string {
  return JSON.stringify([current.provider, current.model, choice])
}

function reasoningChoices(current: ModelSelection, model: CatalogModel, t: TranslateNS<'model'>) {
  const reasoning = model.reasoning
  if (reasoning === undefined || reasoning.efforts.length === 0) throw new Error(t('reasoning.unsupported'))
  const effective = current.reasoningEffort ?? reasoning.defaultEffort
  return [
    ...reasoning.defaultEffort === undefined
      ? [{ id: choiceId(current, 'default'), label: t('effort.providerDefault'), active: effective === undefined, effort: undefined }]
      : [],
    ...reasoning.efforts.map(effort => ({
      id: choiceId(current, `effort:${effort.id}`), label: effort.name, active: effective === effort.id, effort: effort.id,
      ...effort.description === undefined ? {} : { detail: effort.description },
    })),
  ]
}

/**
 * Register controls over the session directory and the existing global processing-tier setting.
 * @param scope - contribution owner, including its disposal lifecycle.
 * @param t - model namespace translator.
 */
export function registerControlCommands(scope: ClientContext, t: TranslateNS<'model'>): void {
  const command = scope.get('commandUi') as CommandUiContract
  const sessions = scope.sessions
  let speed: SettingsScope<{ tier: Tier }> | undefined
  const available = (session: ClientSessionContext): boolean => sessions.subagentAddress(session.sessionId) === undefined
  const currentModel = async (session: ClientSessionContext) => {
    if (!available(session)) throw new Error(t('command.unavailable'))
    const directory = scope.modelDirectories.directoryFor(session.sessionId)
    await directory.load()
    const state = directory.store.getSnapshot()
    const current = state.current
    const model = state.groups.find(group => group.id === current?.provider)?.models.find(model => model.id === current?.model)
    if (state.status !== 'ready' || !state.routable || current === null || model === undefined) throw new Error(t('command.modelUnavailable'))
    return { directory, current, model }
  }
  const speedSetting = async () => {
    const settings = scope.get('settingsScope')
    if (settings === undefined) throw new Error(t('fast.unavailable'))
    speed ??= settings.bind<{ tier: Tier }>({ namespace: 'llm-speed' })
    await settings.describe().ensure()
    const state = speed.getSnapshot()
    if (state.value === undefined) throw new Error(t('fast.unavailable'))
    if (!state.writable) throw new Error(t('fast.readOnly'))
    return { setting: speed, tier: state.value.tier }
  }
  const tiersOf = (model: CatalogModel): readonly Tier[] => {
    const tiers = model.serviceTiers
    if (tiers === undefined || !tiers.includes('priority')) throw new Error(t('fast.unsupported'))
    return tiers
  }

  scope.effect(() => command.register({
    name: 'fast', description: t('fast.description'), available,
    ui: {
      kind: 'popupSelect',
      options: async (session): Promise<SelectOption[]> => {
        const { current, model } = await currentModel(session)
        const tiers = tiersOf(model)
        const { tier } = await speedSetting()
        return tiers.map(value => ({
          id: choiceId(current, value), label: t(`fast.${value}`), active: value === tier, detail: t('fast.scope'),
          ...value === 'priority' ? { confirmation: {
            title: t('fast.confirmTitle'), description: t('fast.confirmDescription'),
            acknowledgeLabel: t('fast.acknowledge'), cancelLabel: t('fast.cancel'), confirmLabel: t('fast.confirm'),
          } } : {},
        }))
      },
      onSelect: async (option, session) => {
        const { current, model } = await currentModel(session)
        const tier = tiersOf(model).find(value => choiceId(current, value) === option.id)
        if (tier === undefined) throw new Error(t('command.stale'))
        const { setting } = await speedSetting()
        await setting.set('tier', tier)
        if (setting.getSnapshot().value?.tier !== tier) throw new Error(t('fast.saveError'))
      },
    },
  }), 'ui-model-selection: /fast contribution')

  scope.effect(() => command.register({
    name: 'reasoning', description: t('reasoning.description'), available,
    ui: {
      kind: 'popupSelect',
      options: async (session) => {
        const { current, model } = await currentModel(session)
        return reasoningChoices(current, model, t).map(({ effort: _effort, ...option }) => option)
      },
      onSelect: async (option, session) => {
        const { directory, current, model } = await currentModel(session)
        const choice = reasoningChoices(current, model, t).find(candidate => candidate.id === option.id)
        if (choice === undefined) throw new Error(t('command.stale'))
        await directory.select({ provider: current.provider, model: current.model,
          ...choice.effort === undefined ? {} : { reasoningEffort: choice.effort } })
      },
    },
  }), 'ui-model-selection: /reasoning contribution')
}
