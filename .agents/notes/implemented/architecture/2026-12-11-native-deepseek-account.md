# Agent Note: Native DeepSeek account provider

Status: implemented

## Problem

DeepSeek account sign-in and account-billed model requests use a platform grant. The existing DeepSeek API-key adapter has a separate credential source and model catalog. The Host needs to preserve both routes when a user changes the selected model.

## Decision

The native Host registers `deepseek-account` once. The existing authorization RPCs own browser PKCE, callback validation, grant storage and sign-out. The credential store keeps the issuer-bound account grant and device ID in separate records. Successful login, sign-out and a matching rejected grant invalidate the account model-listing cache and signal active requests. The callback listener is ephemeral and loopback-only. [DeepSeek account service](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/account/deepseek-account/src/index.ts)

The dedicated account route shares the native Messages and Files implementation with `deepseek-official`. It requests its own credential for the saved inference origin and sends `x-dsh-auth-token` on that origin. Its listing uses `/models` at the same origin. Cache scope includes the listing URL and credential revision. An explicit account configuration and a distinct provider ID keep API-key and account-billed requests independent. [DeepSeek account model route](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/llm/llm-deepseek-account/src/index.ts)

## Alternatives considered

**Reuse the API-key route.** Account billing uses a distinct grant, discovery catalog and sign-out lifecycle. A shared provider ID would obscure which credential owns a saved model selection and when the Host must invalidate its cached listing.

## Consequences

Account models appear in the existing model picker. The account directory uses the served catalog and accepts `modelOverrides` by model ID. Profiles keep the explicit account provider ID on their saved selections. Account grant values and verifier information stay in the Host.

Account models may declare [in-history system and tool capabilities](2026-12-11-native-deepseek-message-updates.md). [Platform account data and listing refresh](2026-12-11-native-deepseek-platform-data.md) share the same grant lifetime.

## Testing

The [native snapshot](../../../../apps/desktop-rust/tests/snapshots/native-deepseek-account.json) exercises sign-in, catalog and Messages dispatch, rejection of a foreign origin, transcript replay and independent API-key access after account sign-out.
