# @hydraharness/harness-client-ui-agent-team

One browser plugin presents the native root Session's `agentTeam` projection across Standard, Code Mode and authored presets. Mode and task data belong to the Host; the client retains only viewing choices, pending operations and Host-capability metadata.

## Mode and shared tasks

The model menu's Agent teamwork row opens a pane with the saved On/Off selection, an Enable agent teamwork switch and its token-cost explanation. A capability probe hides the feature on unsupported Hosts. Blank roots begin off. Addressed and listed subagent Sessions expose no Team controls. Writes wait for Host acknowledgment and projection updates; failures preserve the saved selection and remain visible.

Turning off Team mode refreshes the root's request-history metadata. Once that root has used a model, a Session-targeted confirmation explains the coordination and cache effects. Cancel, Escape or closing the confirmation preserves mode. Disabling retains tasks and conversations and hides the board. A model selection without a committed request does not require confirmation.

The Shared tasks header action appears only for an enabled root with nondeleted tasks or a persisted-record failure. It opens a read-only pane ordered by in-progress tasks, pending tasks, then completed tasks in reverse source order. Details include the saved assignee, dependencies and advisory write warnings. Task mutations remain model tools. Mode and task changes replay from the existing Session projection after reconnect or restart; no per-preset board or mode cache exists.

## Integration

Mount this package beside `ui-model-selection` and `ui-conversation`. The model menu declares additive `conversation.input.model.options` and keyed `conversation.input.model.pane` slots; this package contributes the Team row and pane. The header uses the existing `conversation.session.header.actions` slot. A root overlay owns disable confirmation independently of the model menu lifetime.

Native `agentTeams.get` and `agentTeams.setEnabled` accept `{sessionId}` and `{sessionId,enabled}` and return the root projection plus RPC-only `hasUsedModel` metadata. The connection handshake must advertise Team support before this adapter calls its endpoints. Capability changes refresh root availability. Calls use the shared Connection RPC carrier. The Host publishes durable changes through `session/projection` with key `agentTeam`. Metadata probes do not create a competing task store.

The interaction baseline is the [pinned DeepSeek Agent Team UI](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/client/ui-agent-team/README.md).

## Model Experience

### Human mode selection

#### What the model sees

This browser package adds no prompt content or model tool. The native Team service owns the model-visible tools and coordination instructions affected by the saved `agentTeam.enabled` mode.

#### Token effect

No direct token cost. The native Team service owns any additional coordination content and tool schemas.

#### KV Cache effect

No direct effect; the Host owns mode-dependent model input.

## Known Limitations and Deferred Work

- The current shell uses a header pane instead of DeepSeek's separate Session panel. Task and assignee data remain shared with the root's ordinary subagent tree.
- A task board is read-only; teammate lifecycle, message routing and task mutations belong to their existing Host operations.
