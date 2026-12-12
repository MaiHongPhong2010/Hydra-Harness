# Agent Note: Native session messages use the recipient's durable inbox

Status: implemented

## Problem

The optional [DeepSeek session-control tool](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/session/tool-session-control/README.md) lets a Web agent relay a user-requested message to an existing independent session. A receipt must identify the incoming message even if the recipient has an active turn or requires restoration from disk.

## Decision

Register one Web tool under `hydra-native:session-control`, disabled by default. Built-in presets and the supported package aliases select the same registration. PTC presents it as a direct tool. The recipient's existing admission path appends the relay with a next-step target, and the tool returns the committed message ID. The calling session ID supplies the recorded sender. Target archive checks and prompt admission share the Host's disk lock.

The caller's cancellation signal gates admission. Once admitted, the receiving agent owns its execution. The recipient can resume from its existing session logs without a second delivery store.

## Alternatives considered

**Use the subagent continuation API.** It requires the sender and receiver to share a delegation tree and carries control authority that independent sessions do not have.

**Use a human prompt.** Human provenance would confer authority to change the session's Goal and lose the sending session identity.

## Consequences

Reusing the sender's cancellation channel for the receiving agent would stop an accepted delivery when the sender stops. Admission observes that channel while the target agent keeps its own cancellation state.

## Verification

The [native session-control fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-session-control.rs) passed its default and scoped tool exposure, active and restored delivery, cancellation after receipt, and target refusal scenarios. The receipt and inbox event share the same message ID.
