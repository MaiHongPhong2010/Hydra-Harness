# Agent Note: Code Mode programs select images with inspect

Status: implemented

## Problem

A program may read multiple images while gathering evidence. Sending every subtool image to the model consumes request capacity and obscures which images the program selected. Serialized program values can copy attachment metadata, so that metadata cannot authorize a selection.

## Decision

Use [DeepSeek PTC's explicit inspection](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/core/tool-registry-ptc/src/ptc.ts#L651-L724). The Host binds only finalized, mapped image values at exact JSON paths. The worker associates each original object with its current invocation's image ID in a private `WeakMap`. `inspect` traverses ordinary objects and arrays without evaluating their getters and preserves each selected occurrence. The Host resolves worker output IDs to its own attachment references and writes the ordered text and images to the existing `tool/result` event. Errors in the program retain output already recorded by the worker.

The original nested outcome remains in `tool/code-dispatch`. A `read_image` result requires one mapped image to enter the program. If another tool's finalized images cannot all be bound, the Host queues the full finalized content for the next step with source `ptc-mode`.

## Alternatives considered

**Relay every nested image.** Individual code calls would determine model image input even when a program only needed attachment metadata.

**Recognize images by attachment fields.** A JSON copy or fabricated value could request an earlier attachment. Exact guest object identity ties selection to the current program's tool result.

## Consequences

Image handles expose `attachmentId`, `path`, `width`, and `height` alongside the existing attachment aliases. Native programs can serialize that metadata through `print` or `return`. The resulting JSON loses selection authority. Error results with selected images place the error before the captured output. Text-only failures retain the preceding logs. QuickJS nested text formatting differs from the Node `util.inspect` formatter.

## Verification

The worker tests cover output ordering, image identity, getters and failure. The [HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-code-inspect.rs) and [snapshot](../../../../apps/desktop-rust/tests/snapshots/native-code-inspect.json) exercise selection, deferred context and persistence through `run_code` against a keyless provider. The file and MCP image fixtures exercise the same API.
