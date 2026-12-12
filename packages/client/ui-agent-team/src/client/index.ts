/** Team mode and read-only task views over the native root Session owner. */
import type { ClientContext, SessionId } from '@hydraharness/harness-client-runtime/client'
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type {} from '@hydraharness/harness-client-locale/client'
import type { ConnectionHandle } from '@hydraharness/harness-client-connection/client'
import type {} from '@hydraharness/harness-client-ui-layout/client'
import type {} from '@hydraharness/harness-client-ui-model-selection/client'
import { createController, createRequest, type TeamController } from './api.ts'
import { TeamModeSummary, TeamModePane, TeamDisableConfirmation, type TeamModeInjected, type DisableInjected } from './TeamMode.tsx'
import { TeamBoardAction, type TeamBoardInjected } from './TeamBoard.tsx'
import { en, type TeamKey } from './locales.ts'

declare module '@hydraharness/harness-client-ui-slots' {
  interface LocaleNamespaceMap {
    /** Root Team controls and task board. */
    'agent-team': TeamKey
  }
}

/** Framework services required by the Team view registrations. */
export const inject = ['slots', 'sessions', 'locale', 'connection']

/**
 * Mount one Team UI for all root presets, using the existing Session projection store.
 * @param ctx - browser root supplying Session scopes, slots and dictionaries.
 */
export function apply(ctx: ClientContext): void {
  const controllers = new Map<SessionId, TeamController>()
  const connection = ctx.get('connection') as ConnectionHandle
  const transport = createRequest(connection.rpc)
  const send: ReturnType<typeof createRequest> = (method, payload) =>
    connection.hostDescription.getSnapshot()?.capabilities?.agentTeams === true
      ? transport(method, payload) : Promise.reject(new Error('Team mode is unavailable on the connected Host.'))
  const request = createSnapshotStore<SessionId | null>(null)
  const forSession = (id: SessionId): TeamController => {
    const existing = controllers.get(id)
    if (existing !== undefined) return existing
    const controller = createController(id, send)
    controllers.set(id, controller)
    const child = ctx.sessions.subagentAddress(id) !== undefined || ctx.sessions.list.getSnapshot().byId[id]?.origin === 'subagent'
    if (!child) void controller.probe()
    ctx.sessions.scope(id)?.effect(() => () => { controller.dispose(); controllers.delete(id) }, 'ui-agent-team: root metadata lifetime')
    return controller
  }
  const actions = (id: SessionId): TeamModeInjected => {
    const controller = forSession(id)
    return { hooks: { capability: controller.source }, probe: controller.probe, select: controller.select,
      requestDisable: () => { request.set(id) } }
  }
  ctx.effect(() => ctx.locale.register('agent-team', { en }), 'ui-agent-team: dictionaries')
  ctx.effect(() => () => {
    for (const controller of controllers.values()) controller.dispose()
    controllers.clear(); request.set(null)
  }, 'ui-agent-team: metadata cleanup')
  const reconnect = (): void => { for (const controller of controllers.values()) void controller.probe() }
  ctx.on('connection/reset', reconnect)
  ctx.effect(() => connection.hostDescription.subscribe(reconnect), 'ui-agent-team: Host capabilities')
  ctx.slots.inject('conversation.input.model.options', () => ctx.slots.register({
    name: 'conversation.input.model.options', id: 'agent-team', locale: 'agent-team', inject: actions,
  }, TeamModeSummary))
  ctx.slots.inject('conversation.input.model.pane', () => ctx.slots.register({
    name: 'conversation.input.model.pane', key: 'agent-team', locale: 'agent-team', inject: actions,
  }, TeamModePane))
  ctx.slots.inject('conversation.session.header.actions', () => ctx.slots.register({
    name: 'conversation.session.header.actions', id: 'agent-team', order: 25, locale: 'agent-team',
    inject: (id): TeamBoardInjected => ({ hooks: { capability: forSession(id).source } }),
  }, TeamBoardAction))
  ctx.slots.inject('shell.overlay', () => ctx.slots.register({
    name: 'shell.overlay', id: 'agent-team.disable', locale: 'agent-team',
    inject: (): DisableInjected => ({
      hooks: { disableRequest: request },
      cancel: (id) => { if (request.getSnapshot() === id) request.set(null) },
      disable: id => forSession(id).select(false),
    }),
  }, TeamDisableConfirmation))
}
