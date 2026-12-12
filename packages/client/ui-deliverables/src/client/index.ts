/**
 * Deliverables browser plugin: successful mutation paths and durable final-file
 * declarations share the turn-tail entry and closing file-mention resolver.
 * Native declaration actions authorize persisted event coordinates on the Host.
 */
import type { ConnectionHandle } from '@hydraharness/harness-client-connection/client'
import type { ClientContext } from '@hydraharness/harness-client-runtime/client'
import type { ChatFileMentions } from '@hydraharness/harness-client-ui-conversation/client'
import type {} from '@hydraharness/harness-client-locale/client'
import { Deliverables } from './Deliverables.tsx'
import { createPresentedOpenController } from './present-open.ts'
import { readTextPage } from './text-preview.ts'
import { en, NS, type DeliverablesKey } from './locales.ts'
import {
  deliverablesDefinition, producedFileMentions, selectDeliverables,
} from './turn-deliverables.ts'

declare module '@hydraharness/harness-client-ui-slots' {
  interface LocaleNamespaceMap {
    /** Produced-files row copy. */
    'deliverables': DeliverablesKey
  }
}

export { ProducedFiles, type ProducedFilesProps } from './ProducedFiles.tsx'
export { producedForClosing } from './turn-deliverables.ts'

/** Required services for the tail-slot registration and its dictionaries. */
export const inject = ['slots', 'locale', 'conversationEvents', 'connection']

/**
 * Client plugin body: register the dictionaries and the turn-tail entry.
 * @param ctx - client root context.
 */
export function apply(ctx: ClientContext): void {
  const connection = ctx.get('connection') as ConnectionHandle
  const presented = createPresentedOpenController()
  ctx.effect(() => () => presented.dispose(), 'ui-deliverables: native actions')
  ctx.on('connection/reset', () => { presented.reset() })
  ctx.conversationEvents.register(deliverablesDefinition)
  ctx.effect(() => ctx.locale.register(NS, { en }), 'ui-deliverables: dictionaries')
  ctx.slots.inject(
    'conversation.chat.turnTail',
    () => ctx.slots.register({
      name: 'conversation.chat.turnTail',
      select: selectDeliverables,
      locale: NS,
      inject: () => ({
        isLoopback: connection.isLoopback,
        hooks: { hostDescription: connection.hostDescription, presented: presented.state },
        loadPresentedHost: presented.loadHost,
        openPresented: presented.open,
        readTextPage,
      }),
    }, Deliverables),
  )
  // The prose side of the same vocabulary: the chat view reaches this face
  // via ctx.get, so its absence — this plugin composed out — is the off state.
  const t = ctx.locale.bind(NS)
  const mentions: ChatFileMentions = {
    forClosing(owner) {
      const matched = selectDeliverables(owner)
      if (matched === null) return undefined
      const paths = [...new Set([...matched.produced, ...matched.presented.map(file => file.path)])]
      return producedFileMentions(paths, owner.openFile, path => t('produced.open', { name: path }))
    },
  }
  ctx.provide('chatFileMentions', mentions)
}
