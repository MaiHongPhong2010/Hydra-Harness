# Agent Note: Share native DeepSeek request extensions across presets

Status: implemented

## Problem

The [DeepSeek Messages adapter](2026-12-11-native-deepseek-messages-files.md) owns model content, authentication and Files transport. The [DeepSeek request-extension registry](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/llm/deepseek-llm-api-extensions/README.md) lets independent providers add metadata and confirm its receipt at the HTTP level. Rust had no equivalent owner.

## Decision

Keep the registry with the shared DeepSeek runtime used by the dedicated Messages routes. A registration reserves one field or a validated Harness header for the lifetime of its native effect. A request captures its field providers and shares one immutable base body while they prepare concurrently. The adapter refuses field collisions before sending. The prepared values and acceptance operations belong to that HTTP attempt, including when an effect is replaced before the response arrives.

HTTP 2xx consumes the acceptance operations before SSE processing. Every operation settles before the adapter reports a failure. The adapter drops the operations when the request fails before HTTP acceptance. The live Session header supplies attribution for subagent requests. Ordinary and side conversations omit the subagent headers.

## Alternatives considered

**Put subagent headers directly in the adapter.** That would bind Session attribution to request formatting and leave later metadata providers without a registration or acceptance lifecycle.

**Register one service per Agent preset.** A session preset can select a route. The DeepSeek runtime already owns effects shared by that route, including credentials, request attempts and Files.

## Consequences

Native providers can extend dedicated Messages calls with owned JSON values. The provider supplies semantics and handles any acceptance state it retains. Subagent attribution uses two header registrations. The [outbound collectors](2026-12-12-native-retire-outbound-collectors.md) have been removed. [Saved Session history](2026-12-12-native-local-session-history.md) stays outside this registry.

## Verification

The [HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-deepseek-api-extensions.rs) exercises actual nested subagent requests, side conversations and replay. The [transport fixture](../../../../apps/desktop-rust/src/rust_host_deepseek_extension_transport_tests.rs) checks the sent body, header, duplicate-field refusal and acceptance on HTTP success.
