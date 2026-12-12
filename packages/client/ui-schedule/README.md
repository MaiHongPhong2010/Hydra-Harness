---
description: "Manage native Host automation tasks from the Hydra Web sidebar or conversation header."
kind: "package-reference"
---

# @hydraharness/harness-client-ui-schedule

The native Schedule adapter opens one task manager from the sidebar footer or a conversation header. It uses the Rust Host's same-origin Schedule HTTP endpoints and the existing Web dialog and form controls. Opening the manager does not activate a conversation.

The editor supports delayed, absolute, interval, daily, weekly, Cron, and RRULE timing, with existing-conversation, reusable-new-conversation, and per-run-conversation destinations. The Host validates recurrence and destination rules. Content-only edits retain the exact stored timing and occurrence. Field edits and discard operations address their rendered draft, and delivery pagination ignores a task removed during review. Failed writes and concurrent edits retain the draft; Review with my edits reapplies changed groups to the latest revision before a separate Save.

The manager provides status filters, search, pause, resume, Run now, confirmed deletion, removal of ended tasks, and saved delivery records. Acknowledged mutations and Schedule change events refresh the shared authoritative catalog. Queued or running tasks hold editing and lifecycle controls. Delivery records confirm inbox admission and do not claim model execution success.

## Integration

Mount this browser package beside the native Schedule Host. Its package exports follow the standard client module loader. The connection handshake advertises Schedule support before the adapter reads its endpoints. A missing capability hides both launchers. Capability changes and connection resets refresh availability. Shared aggregate references, bundle declarations, and staged frontend assets are owned by the assembling application. The adapter does not require changes to the Codex application.

The native Host sends `schedule/changed` with no arguments after a task write or after a tracked execution returns to idle. The browser rereads the catalog after the event.

The interaction baseline is [DeepSeek Harness Schedule UI at the pinned revision](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/client/ui-schedule/README.md).

## Model Experience

None, as this browser package registers no model tools and sends no automatic instructions.

#### KV Cache effect

None.

## Known Limitations and Deferred Work

- The local shell supplies a manager dialog. Upstream main-panel navigation, right-sidebar task tabs, recommendations, row marks, and transcript cards remain outside this adapter.
