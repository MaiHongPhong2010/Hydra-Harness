# Agent Note: Native DeepSeek Messages updates

Status: implemented

## Problem

Replacing the complete leading instructions and tool declarations on each request discards when a model saw changed instructions or gained access to a tool. Capable DeepSeek Messages models accept these updates at their positions in the conversation.

## Decision

The native request header records the effective named instructions and active tool definitions. The selected conversation determines each update's position. The Messages adapter retains the initial prompt in the leading field and sends subsequent system and tool changes after the matching user or tool-result group. A committed compaction checkpoint makes the next request establish a fresh baseline. [DeepSeek system admission](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/core/system-prompt/src/admission.ts) [DeepSeek Messages serialization](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/llm/llm-deepseek/src/serialize.ts)

Both Messages routes use the resolved model capabilities. A later tool addition defers the declared tool until its recorded activation. The addition-only mode rebases declarations on removal. A changed definition for a previously declared name also starts a new declaration set. The active schemas in the request header still describe dispatch permissions. [DeepSeek tool projection](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/llm/llm/src/content.ts#L313)

## Alternatives considered

**Persist each provider update as a new native conversation surface event.** The accepted headers already contain the active definitions and can capture named instructions at the same boundary. Keeping their projection outside the displayed conversation preserves existing message, tool-result and compaction addressing.

## Consequences

Historical native headers lack named instruction sections. Those sessions establish a baseline when they first use this projection. A compaction or definition change can alter the request prefix and invalidate provider cache reuse. Models without the update capabilities use the ordinary native declarations and leading prompt.

## Verification

The [HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-deepseek-messages-dynamic.rs) compares Plan transitions with and without the capabilities. It verifies immediate tool results, deferred activation, the prior wire prefix, and replay after Host restart. The [snapshot](../../../../apps/desktop-rust/tests/snapshots/native-deepseek-messages-dynamic.json) records the provider request sequence. Unit checks cover declaration rebasing, system replacements and validated snapshots. [Executed checks](../../../tasks/rust-core-plugin-parity.md#native-deepseek-messages-updates)
