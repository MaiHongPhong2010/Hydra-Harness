# Agent Note: Native SDK query commands

Status: implemented

## Problem

SDK input needs the same command recognition and lifecycle reporting as the native conversation. A command receipt identifies the durable command. A command can also enqueue work that continues after that receipt.

## Decision

The Rust SDK routes the supported query forms through the current session's native command handlers. It compiles no separate tool or command registry. Text that matches no supported command goes through ordinary prompt admission. Recognized commands retain their native validation and never reach the model as fallback input. [DeepSeek routing](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/sdk/server/src/server.ts#L371-L417)

The SDK subscribes before dispatch and uses matching `command/run` and `command/done` records to identify admitted work. A stream marker places command replies after the corresponding durable notifications on stdout. A command with no model activity completes in the same dispatch. A command that admits input waits through the native idle and Goal scheduling fence. Goal completion carries the first terminal outcome for the admitted Goal and the assistant reply through that fence. [DeepSeek completion](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/sdk/server/src/query-activity.ts#L103-L156)

Hydra's TypeScript and Python clients request `capabilities.sessionQuery` during initialization. An explicit acknowledgment selects query routing for `run()`. With a runtime that omits the acknowledgment, `run()` sends `session/prompt`. The client subscribes before dispatch and pairs command lifecycle events and completion with the receipt's command ID. A rejected query ends that call because its runtime state may already have changed.

The SDK exposes interactive questions only after the caller opts in during initialization. The stdio peer projects the native question and cancellation events into the DeepSeek SDK methods. The existing pending question registry verifies each reply and owns the resulting Plan decision. The question UUID correlates the runtime request, its answer and any cancellation. A runtime abort removes the pending entry before publishing cancellation, so a later reply cannot approve the Plan. [DeepSeek SDK bridge](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/sdk/server/src/user-questions.ts)

## Alternatives considered

**Send all SDK input through `session/prompt`.** A plain prompt places slash text in the model's inbox. It cannot apply a native command or give the client its durable execution ID.

## Consequences

SDK Plan mode uses the existing durable Plan state. A client with a question callback can approve, return feedback, or dismiss a review. Without a question callback, the client receives the proposed plan as a reply and can issue `/plan off` to leave planning. The SDK keeps accepting requests and answers while an earlier command's model work runs.

## Verification

The [native SDK fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-jsonrpc.rs) and [query snapshot](../../../../apps/desktop-rust/tests/snapshots/native-sdk-query.json) cover ordinary input, command identity and ordering, an inline Plan image, and automatic Goal work through the final reply.

The [dual SDK fixture](../../../../apps/desktop-rust/tests/present-sdk-smoke.py) runs the public `run()` APIs for TypeScript and Python. It verifies both completion orders and compares the corresponding events and normalized image against the reopened transcript.

The [Plan review snapshot](../../../../apps/desktop-rust/tests/snapshots/native-plan-review-sdk.json) covers approval and typed feedback through both SDKs. It pairs the reverse-direction question and reply with the original command and checks the reopened transcript. The native stdio fixture covers dismissal, malformed and late replies, and cancellation before shutdown acknowledgement.
