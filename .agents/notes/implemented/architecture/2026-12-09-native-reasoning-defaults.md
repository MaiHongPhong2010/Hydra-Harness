# Agent Note: Native reasoning configuration and durable defaults

Status: implemented

## Problem

The Rust catalog needs the same explicit reasoning declarations as the installed provider configuration. A boolean capability cannot express provider spellings or the exact offered levels. A materialized default also becomes indistinguishable from a user choice when reconstructed from the latest request header, which can pin an obsolete default after a configuration edit. Reasoning budgets must respect the actual output cap rather than silently expanding it.

## Decision

The [native reasoning resolver](../../../../apps/desktop-rust/src/rust_host_reasoning.rs) consumes the [existing per-model declaration format](../feature/2026-08-08-pi-ai-per-model-reasoning-declarations.md): false disables the capability; a nonempty map declares exact selector IDs and provider spellings. Only Off accepts null. Catalog metadata reports declared levels in canonical order and advertises a provider default only when that model offers it. An incompatible default fails when requested without hiding the catalog. Explicit selections override defaults and never clamp to a different level.

OpenAI protocols send the configured value through their respective reasoning field. Null Off omits it. Anthropic supports manual budgets and explicit adaptive mode through `compat.forceAdaptiveThinking`, with model settings overriding provider settings. Manual mode uses configurable canonical-level budgets, including the existing high-budget aliases for xhigh and max; its map values must be canonical names because that API has no effort string. Adaptive mode sends the mapped effort through `output_config`. Anthropic Off disables thinking and uses canonical history without opaque thinking blocks for that request. These conversions follow the documented [OpenAI controls](https://developers.openai.com/api/docs/guides/reasoning) and [Anthropic budget rules](https://platform.claude.com/docs/en/build-with-claude/extended-thinking).

The model resolves its controls before request-header logging. The existing `config.reasoningEffort` records the effective selector ID. Read-only `config.nativeReasoning` contains version 1, the API name and the resolved provider parameters. It is native adapter metadata, not an accepted client override. Including the parameters in header equality records a changed wire mapping or budget even when the selector ID stays the same. No credentials enter this data. The standard `adapterDefaults.reasoningEffort` marker distinguishes a provider default from an explicit choice. Session recovery removes only that materialized selection so the current provider default can resolve again; explicit choices remain pinned.

Manual budgets validate against the configured model cap and are checked again after the SDK cap applies. Requests with no room for the thinking budget fail before provider I/O. Native resolution keeps the explicit total output cap; it neither adds the thinking budget nor shrinks it silently. Provider fields validate even with an empty model list. The Settings schema advertises the supported APIs and the same reasoning declarations used by validation.

## Alternatives considered

A global list of assumed provider levels would advertise controls the exact model may reject. A boolean loses aliases and cannot distinguish omitted controls from disabled reasoning. Saving a materialized default as an explicit selection prevents later provider edits from taking effect. Logging only the selector ID conceals changed wire values. Inflating the output cap violates a caller's requested token ceiling; silently reducing a budget changes the requested control without recording that decision.

## Consequences

The common chat driver, CLI, ACP and JSON-RPC share reasoning resolution. Configured routes retain their existing settings format and event vocabulary. Omitted declarations preserve provider defaults without inventing an Off control for a non-reasoning model. The [embedded catalog](2026-12-09-native-installed-model-catalog.md) supplies installed model offers and Completions compatibility controls. Additional compatibility switches and other provider protocols remain independent ports. This decision does not replace the Cordis catalog's broader compatibility resolver.

## Verification

The [executable fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-reasoning.rs) runs Headless against all three native protocols. Its [parameter snapshot](../../../../apps/desktop-rust/tests/snapshots/native-reasoning-parameters.json) covers mapped controls, Off, omission and defaults; its [selection snapshot](../../../../apps/desktop-rust/tests/snapshots/native-reasoning-selection.json) covers live wire changes, explicit choices and default restoration. Additional cases reject malformed declarations, invalid budgets and unsafe capacities before writes or provider calls, and recover a session after a rejected SDK cap. A separate native controller changes a mapping during a real tool turn and a provider default across restart. The existing Node header reader preserves its resolved parameters and default markers without running Node inside the Rust Host.
