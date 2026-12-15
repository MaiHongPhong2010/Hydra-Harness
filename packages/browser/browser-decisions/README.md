# `@hydraharness/harness-browser-decisions`

Optional advisory `browser_decide` and `process_decide` tools choose among caller-supplied action labels. Both accept observed state, a question, and at least two distinct nonempty choices. The calling agent receives the advice through its ordinary logged tool result and retains responsibility for execution and permissions.

The global `browser-decisions` namespace owns `enabled` (default `false`), `provider` and `model` (both default empty), `timeoutMs` (default `30000`), and `maxOutputTokens` (default `512`). Off removes both tool definitions and rejects retained references before provider I/O. Pending requests keep their captured route and may complete. Plugin disposal cancels and drains owned requests.

When enabled with an empty provider and model, each invocation follows its calling agent's current request-header route, falling back to that agent's initial options before its first request. Main agents and subagents resolve their own sessions independently. A nonempty provider and model select that exact catalog entry. A provider named `jev` with an empty model uses `ctx.jev`; a chat provider literally named `jev` with a nonempty model uses the ordinary LLM adapter.

Conversation decisions require an initiating agent and a registered catalog model that supports conversation endpoints. The selected adapter receives one independent request with no tools and no conversation history. Its output token budget is reduced to any smaller model default or context capacity. `decision/request` retains its exact normalized config, messages, system prompt, tools, and originating call id before streaming. Responses must finish normally and contain only a JSON object with a supplied `choice` and optional finite `confidence` in the range zero to one. The consumer abstains on missing routes, media-only models, malformed responses, cancellation, timeout, and provider failure without switching providers or exposing upstream diagnostics.

The dedicated Jev route uses its existing validated choice API and requires confidence. Missing Jev or credentials returns an unavailable result. Jev's provider configuration owns its request timeout and model.

## Model Experience

### Tool schema

#### What the model sees

The generated [tool catalog](../../../docs/tool-catalog.md#hydraharness-browser-decisions) describes `browser_decide` for browser actions and `process_decide` for other task actions. Both provide advice only.

#### Token effect

Two tool definitions join the calling agent's prompt while the preference is enabled. Each invocation submits one independent advisory request.

#### KV Cache effect

Enabling or disabling the preference changes the tool prefix. Independent requests preserve the conversation prefix.

### Decision result

#### What the model sees

Chat decisions render `Decision model chose <label> (<confidence>% confidence).`, omitting confidence when absent. Jev decisions retain `Jev chose <label> (<confidence>% confidence).` Unavailable decisions render `Decision model unavailable: <reason>`.

#### Token effect

The ordinary tool call retains observed state and candidate labels. Its short result appends to the calling session, while the independent model request has its own usage accounting.

#### KV Cache effect

Advice appends after existing conversation messages. The auxiliary request does not replace or rewrite conversation history.

## Known Limitations and Deferred Work

- Decisions select among supplied candidates and execute through the caller's ordinary tools and policy.
- The calling agent chooses when advice is useful. The plugin does not add an automatic request to every loop step.
- Unknown endpoint metadata follows the shared conversation eligibility rules. Catalog presence does not establish live authentication, quota, or decision quality.
