# Agent Note: Native timed user questions

Status: implemented

## Problem

A blocking question ties up the current turn until a person replies. DeepSeek also supports a bounded foreground wait. After it expires, the agent may continue and the person may still answer the same tool call.

## Decision

The effective `tool-ask-user` settings select the timed schema on the existing `ask_user_question` registration. The Host owns the deadline and gives each active Web answer panel a stream claim. The foreground tool returns its answer, a pending result with its call ID, or a terminal error. Plan review retains the [blocking question lifecycle](2026-12-11-native-user-questions.md). [DeepSeek timed tool](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/interaction/tool-ask-user/src/timed.ts)

The selected session history defines the answerable and settled calls. A late answer enters the owning session through the inbox as `user-question-reply`. The Host checks the call and duplicate ownership under the same coordinator used to publish the inbox change. The canonical admitted message settles the projected call. [DeepSeek durable projection](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/interaction/user-questions/src/projection.ts)

## Alternatives considered

**Store pending questions in a separate profile document.** The selected history already contains the tool request, timeout, terminal answer and inbox events. A separate document would need to stay in sync during restarts, branches and history edits.

## Consequences

Closing the claim stream releases the foreground wait to the Host deadline. A pending timed question can remain answerable after restart. A queued answer changes the model history only when the ordinary inbox admits it. The late answer operation belongs to the Web Host. The public SDK callback remains scoped to the live wait.

## Verification

The [native HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-timed-questions.rs) holds a live question beyond its unclaimed deadline and checks timeout, same-session late admission, rejection of a foreign session or duplicate submission, and replay after restart. It compares the resulting transcript with the [keyless snapshot](../../../../apps/desktop-rust/tests/snapshots/native-timed-questions.json). Executed checks are recorded in the [migration task](../../../tasks/rust-core-plugin-parity.md#native-timed-user-questions).
