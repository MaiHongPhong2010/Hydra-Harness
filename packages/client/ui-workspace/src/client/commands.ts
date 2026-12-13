/** Client Session commands share the workspace service's durable operations. */
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { ClientContext, SessionId } from '@hydraharness/harness-client-runtime/client'
import type { ClientSessionContext, CommandRegistry } from '@hydraharness/harness-client-ui-input-trigger/client'
import { CommandRenameOverlay, type CommandRenameInjected, type RenameRequest } from './CommandRenameOverlay.tsx'

/**
 * Register commands only while the optional command registry is composed.
 * @param ctx - Workspace plugin scope owning all command contributions.
 */
export function registerWorkspaceCommands(ctx: ClientContext): void {
  ctx.inject(['commandUi'], (scope: ClientContext) => {
    const registry = scope.get('commandUi') as CommandRegistry
    const sessions = scope.sessions
    const workspaces = scope.workspaces
    const t = scope.locale.bind('workspace')
    const renameRequest = createSnapshotStore<RenameRequest | undefined>(undefined)
    const pending = new Set<SessionId>()
    let disposed = false
    const inspect = ({ sessionId }: ClientSessionContext) => {
      const summary = sessions.list.getSnapshot().byId[sessionId]
      const binding = sessions.binding(sessionId)
      if (summary === undefined || binding === undefined) return undefined
      const snapshot = binding.session.getSnapshot()
      if (!disposed && !pending.has(sessionId) && !summary.running && summary.pendingInteraction === undefined
        && summary.origin !== 'subagent' && sessions.subagentAddress(sessionId) === undefined
        && !snapshot.running && !snapshot.removed && snapshot.openState === 'open'
        && snapshot.subagent === null && !workspaces.list.getSnapshot().archivedSessionIds.includes(sessionId)) {
        return { session: binding.session, summary }
      }
      return undefined
    }
    const usable = (session: ClientSessionContext): boolean => inspect(session) !== undefined
    const requireSession = (session: ClientSessionContext) => {
      const owned = inspect(session)
      if (owned === undefined) throw new Error(t('command.unavailable'))
      return owned
    }
    const run = async (session: ClientSessionContext, action: () => Promise<void>): Promise<void> => {
      requireSession(session)
      pending.add(session.sessionId)
      try { await action() } finally { pending.delete(session.sessionId) }
    }
    const open = (source: SessionId, target: SessionId): void => {
      if (!disposed && sessions.list.getSnapshot().current === source) sessions.open(target)
    }
    const renameSession = async (sessionId: SessionId, title: string): Promise<void> => {
      const { session } = requireSession({ sessionId })
      await run({ sessionId }, async () => {
        const result = await session.rename(title)
        if (!result.ok) throw new Error(result.error.message)
      })
    }
    const closeRename = (sessionId: SessionId): void => {
      if (renameRequest.getSnapshot()?.sessionId === sessionId) renameRequest.set(undefined)
    }
    scope.effect(() => () => { disposed = true; renameRequest.set(undefined) }, 'ui-workspace: command lifetime')
    scope.slots.inject('conversation.input.overlay', () => scope.slots.register({
      name: 'conversation.input.overlay', id: 'workspace-rename', order: 2, locale: 'workspace',
      inject: (): CommandRenameInjected => ({ hooks: { renameRequest }, closeRename, renameSession }),
    }, CommandRenameOverlay))
    scope.effect(() => registry.register({
      name: 'branch', description: t('command.branch'),
      available: usable,
      ui: {
        kind: 'popupSelect',
        options: (session, signal) => Promise.resolve().then(() => {
          const owned = requireSession(session)
          if (signal.aborted) throw new Error(t('command.cancelled'))
          if (owned.summary.blank) throw new Error(t('command.noHistory'))
          return [{ id: 'workspace', label: t('command.branchWorkspace') }, { id: 'worktree', label: t('command.branchWorktree') }]
        }),
        onSelect: async (option, session) => {
          if (option.id !== 'workspace' && option.id !== 'worktree') throw new Error(t('command.invalidBranch'))
          if (sessions.list.getSnapshot().byId[session.sessionId]?.blank !== false) throw new Error(t('command.noHistory'))
          await run(session, async () => {
            const child = await sessions.fork({ sessionId: session.sessionId, increaseTitle: true, worktree: option.id === 'worktree' })
            open(session.sessionId, child)
          })
        },
      },
    }), 'ui-workspace: /branch')
    scope.effect(() => registry.register({
      name: 'archive', description: t('command.archive'), available: usable,
      ui: { kind: 'action', run: async (session) => {
        await run(session, () => workspaces.archiveSession(session.sessionId))
      } },
    }), 'ui-workspace: /archive')
    scope.effect(() => registry.register({
      name: 'new', description: t('command.new'), available: usable,
      ui: { kind: 'action', run: async (session) => {
        await run(session, async () => {
          const workspace = workspaces.list.getSnapshot().items.find(item => item.kind !== 'task' && item.sessionIds.includes(session.sessionId))
          const child = await sessions.create(workspace === undefined ? { projectless: true } : { workspaceId: workspace.workspaceId })
          open(session.sessionId, child)
        })
      } },
    }), 'ui-workspace: /new')
    scope.effect(() => registry.register({
      name: 'rename', description: t('command.rename'), available: usable,
      ui: { kind: 'action', acceptsArgs: true, run: async (session, args) => {
        const owned = requireSession(session)
        const title = args.trim()
        if (title !== '') { await renameSession(session.sessionId, title); return }
        renameRequest.set({ sessionId: session.sessionId, currentTitle: owned.summary.title ?? '' })
      } },
    }), 'ui-workspace: /rename')
  })
}
