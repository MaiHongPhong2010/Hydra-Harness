# Agent Note: Hydra-owned browser control

Status: implemented

## Problem

Every `browser_*` result can put up to 16k characters of text DOM into the session log, then resend that dump on every later turn. Ordinary click/type/scroll work therefore costs O(n²) tokens. The vendored PageAgent ReAct loop looks like a shortcut for that work, but it is a second LLM on the same model plus poll-and-dump of the same 16k snapshot, so it is both worse at the task and more expensive. Index assignment also changes after every action, so Hydra cannot batch by index, and the native chrome did not open or report agent activity when a tool drove the page.

## Decision

Browser permission checks, assigned-tab checks, per-agent action queues, cancellation and connection framing live in the [shared runtime provider](../../../../packages/browser/browser-runtime/README.md). The [native runtime ownership decision](2026-12-07-native-browser-runtime.md) owns CEF model callbacks and assets. Standalone profiles expose core tools; CEF's experimental JavaScript and Full CDP remain separately gated. A transport does not own a second copy of authorization or lifecycle logic.

A model-call ID identifies one in-flight cancellation controller. Duplicate active IDs retain that controller, and transport shutdown closes admission before canceling pending work. This keeps every admitted model request in the cancellation set and prevents permission questions from appearing after the connection closes.

Hydra's ordinary Browser tools operate directly on an observation's controls. Explicit `browser_page_agent_run` tasks use the native CEF executor and the model captured from the owning session. Compact action reports and per-tab diffs reduce repeated observations without changing document-scoped element authority. Taking over a tab revokes pending agent input.

This retains the independent context-cost and permission rationale while the native runtime owns observation and input implementation.

## Alternatives considered

**PageAgentCore as the default executor.** Rejected: it is a second agent on the same model, adds poll latency, and still dumps a full snapshot into Hydra's session log whenever Hydra checks status. The inner loop never enters the session, but the outer poll does, so the default path would be more expensive than Hydra-owned indexed tools.

**Moving ranking and name resolution into PageController.** Rejected: ranking, name resolution, find, and fill belong in the Hydra preload wrapper. The local BrowserAgent copy owns only the DOM controller and mask runtime.

**Screenshot-as-control.** Rejected on the same cost and precision grounds as the original text-DOM decision: vision tokens, a vision-capable model as a hard requirement, and no stable name for one of two identical buttons.

**One `browser_*` schema with a `method` enum.** Rejected: the per-tool schemas document distinct arguments (`name` vs `index`, fill fields, find query) and keep presenters pure over those arguments.

## Consequences

Ordinary actions return bounded reports and reuse a per-tab baseline when the document remains valid. A missing control or invalid baseline requires another observation of the relevant page. Compact output never permits using an element reference from another document. Explicit PageAgent work remains separate from ordinary Browser actions and uses the owning session's captured model route.

## Testing

Runtime tests cover permissions, assigned-tab checks, queueing, cancellation and captured model routing. Real Chromium correctness covers form input, inactive-tab targeting, stale refs, viewport captures and Host denial. Native CEF fixtures own its UI and input behavior. The ACP Browser snapshots pin the assembled tool reports and prompt.
