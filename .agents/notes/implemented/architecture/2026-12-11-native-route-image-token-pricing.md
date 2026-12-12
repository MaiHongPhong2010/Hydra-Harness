# Agent Note: DeepSeek route prices drive native image compaction

Status: implemented

## Problem

Structural estimates of attachment references can be smaller than the cost of visual input. Using those estimates for compaction can retain too much history or reject a checkpoint that reduces provider pressure. A provider usage sample also includes user messages admitted after `step/start`.

## Decision

Use [DeepSeek's per-occurrence pricing](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/llm/llm-deepseek/src/request-pricing.ts#L90-L110) for the dedicated adapter. Retained images use the v41 grid with the route's target dimensions. Messages adds the common preview descriptor. Legacy Completions uses inline images without that descriptor. Omitted images use the same offload text as their request. Text-only routes use the short text substitution, including for previously offloaded occurrences. pi-ai uses the existing heuristic.

The [native meter](../../../../apps/desktop-rust/src/rust_host_token_meter.rs) anchors a finalized assistant message to the immediately preceding surface and its matching header. Both the current surface and the former input are measured under the resolved route. The old input saves image nodes and their projections alongside its structural total. Local-path resolution runs outside the writer lock; the pricing pass shares the resolved path string for occurrences of the same attachment.

The [compaction plan](../../../../apps/desktop-rust/src/rust_host_compaction.rs) uses route prices for threshold, retention and checkpoint size. Summary settlement checks that the relevant prices stayed stable. A committed image-offload retry recomputes the selected span under the original conversation route. The stable structural count remains the value of `shadowedTokenCount` and agrees with existing on-disk claims and public context composition.

## Alternatives considered

**Use the request's prepared bytes to measure images.** Measuring pressure would require image preparation. DeepSeek's estimator needs dimensions and the preview descriptor.

**Record model-specific token estimates in the journal.** A later route can apply different image limits or local access. The canonical attachment references and selected occurrence indexes support repricing without a new event.

## Consequences

Pressure uses the route in the last committed header. Model selection that has yet to commit a header follows the existing switch lifecycle. Transport resizing and provider-specific tokenization can change the reported cost. The public composition retains its structural heuristic, including the existing Rust estimate for offloaded references.

## Verification

Provider tests compare the DeepSeek grid and dimension cap against the pinned calculation. Meter tests cover usage anchors, route changes and failed attempts. The [HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-route-compaction.rs) and [snapshot](../../../../apps/desktop-rust/tests/snapshots/native-route-compaction.json) exercise threshold, priced retention, checkpoint fitting and restart with the structural claim preserved.
