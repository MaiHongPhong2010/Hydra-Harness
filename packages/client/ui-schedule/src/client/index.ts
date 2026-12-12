/** Native HTTP Schedule manager contributed to the existing Hydra Web shell. */
import type { ClientContext, SessionId } from '@hydraharness/harness-client-runtime/client'
import type {} from '@hydraharness/harness-client-locale/client'
import type {} from '@hydraharness/harness-client-connection/client'
import type { ConnectionHandle } from '@hydraharness/harness-client-connection/client'
import type {} from '@hydraharness/harness-api-remotes/client'
import type {} from '@hydraharness/harness-typert-protocol'
import type {} from '@hydraharness/harness-client-ui-conversation/client'
import type {} from '@hydraharness/harness-client-ui-sidebar/client'
import { createController, request } from './api.ts'
import { ScheduleHeaderAction, ScheduleSidebarAction, type ManagerInjected } from './ScheduleManager.tsx'
import { en, type ScheduleKey } from './locales.ts'

declare module '@hydraharness/cordis' {
  interface Events {
    /**
     * The native HostFrame bridge announces an authoritative Schedule catalog change.
     * @mode emit
     */
    'schedule/changed'(): void
  }
}

declare module '@hydraharness/harness-typert-protocol' {
  interface TypertRemoteEventSelection {
    'schedule/changed': true
  }
}

declare module '@hydraharness/harness-client-ui-slots' {
  interface LocaleNamespaceMap {
    /** Native Schedule manager copy. */
    schedule: ScheduleKey
  }
}

/** Framework services required by the native Schedule contributions. */
export const inject = ['slots', 'sessions', 'locale', 'remote', 'connection']

/**
 * Register the shared catalog and the global and per-conversation launchers.
 * @param ctx - browser root supplying slots, navigation, and dictionaries.
 */
export function apply(ctx: ClientContext): void {
  const connection = ctx.get('connection') as ConnectionHandle
  const controller = createController((method, payload) => connection.hostDescription.getSnapshot()?.capabilities?.schedule === true
    ? request(method, payload) : Promise.reject(new Error('Schedule is unavailable on the connected Host.')))
  ctx.effect(() => () => { controller.dispose() }, 'ui-schedule: catalog lifetime')
  ctx.effect(() => ctx.locale.register('schedule', { en }), 'ui-schedule: dictionaries')
  const actions = (): ManagerInjected => ({
    hooks: { catalog: controller.source }, controller,
    openConversation: (id) => { ctx.sessions.open(id as SessionId) },
  })
  const reconnect = (): void => { void controller.probe().then((available) => { if (available) void controller.refresh() }) }
  ctx.effect(() => connection.hostDescription.subscribe(reconnect), 'ui-schedule: Host capabilities')
  ctx.on('connection/reset', reconnect)
  ctx.effect(() => ctx.remote.$on('schedule/changed', () => { void controller.refresh() }), 'ui-schedule: catalog invalidation')
  reconnect()
  ctx.slots.inject('conversation.session.header.actions', () => ctx.slots.register({
    name: 'conversation.session.header.actions', id: 'schedule', order: 30, locale: 'schedule', inject: actions,
  }, ScheduleHeaderAction))
  ctx.slots.inject('sidebar.footer.action', () => ctx.slots.register({
    name: 'sidebar.footer.action', id: 'schedule', order: 20, locale: 'schedule', inject: actions,
  }, ScheduleSidebarAction))
}
