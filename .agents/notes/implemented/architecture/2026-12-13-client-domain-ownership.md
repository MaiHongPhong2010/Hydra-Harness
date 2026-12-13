# Agent Note: Client domain ownership and shared projections

Status: implemented

## Problem

The renderer and the workspace browser need session data without depending on the managers that publish it. Direct imports between composer, queue, chat and layout code also tie presentation to unrelated lifecycle and rendering details.

## Decision

The [client layering rule](../../../../packages/client/AGENTS.md#directory-regime-plugin-packages) applies to type references as well as values. The [runtime contracts](../../../../packages/client/runtime/src/client/contract/sessions.ts) own the outward data and binding interfaces. SessionRuntime owns the [scope lifetime](../../../../packages/client/runtime/src/client/sessions/scope.ts). The [notification primitive](../../../../packages/client/runtime/src/client/contract/notifier.ts) serves sessions and workspaces with separate instances. A shared declaration retains a single identity, including the [extensible interaction map](../../../../packages/client/runtime/src/client/contract/pending.ts).

[Input](../../../../packages/client/ui-conversation/src/client/input/queue-store.ts) projects the runtime's queue directly. The [shared row type](../../../../packages/client/ui-conversation/src/client/contract/queue.ts) derives from that same snapshot. The composer owns editing and admission. The [input bar](../../../../packages/client/ui-conversation/src/client/skeleton/InputBar.tsx) owns decoration. [Turn measurements](../../../../packages/client/ui-conversation/src/client/contract/turn-metrics.ts) and [context readings](../../../../packages/client/ui-conversation/src/client/contract/context-usage.ts) are pure functions of the published data.

The [version picker](../../../../packages/client/ui-conversation/src/client/PromptVersionMenu.tsx) and [reference icon](../../../../packages/client/ui-conversation/src/client/ReferenceIcon.tsx) are private presentation components with no dependency on a feature directory. Both navigation controls retain their own focus and pending state. The [workspace browser](../../../../packages/client/ui-workspace/src/client/browser/WorkspaceBrowser.tsx) and its row components belong to one feature.

## Alternatives considered

Re-exporting implementation modules through a shared file would keep dependencies on the original features. A second queue store would need to coordinate updates and disposal with the session. Moving the version controls into a new slot would change their mount lifetime without introducing a new plugin consumer.

## Consequences

Consumers can share stable data and calculations while subscriptions, error handling and rendering remain with their owners. Changes to a domain also update its direct test imports. The [directory check](../../../../scripts/verify-client-domain-graph.ts) detects relative imports crossing these layers. Runtime, composer and workspace tests cover behavior that the path check cannot verify.
