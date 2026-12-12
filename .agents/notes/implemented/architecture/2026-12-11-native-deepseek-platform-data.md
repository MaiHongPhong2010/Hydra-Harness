# Agent Note: Native DeepSeek Platform data

Status: implemented

## Problem

The native account can authorize model requests but cannot display Platform identity, wallet balances or account notices. The account model list also needs a refresh after its cache ages while the application remains open.

## Decision

The existing DeepSeek account plugin serves profile and wallet reads independently against the configured Platform origin. It reads and reports notifications on the configured Harness origin with the same grant. The browser receives validated display fields. Each request captures the local credential revision and cancels when that grant changes. Revocation removes a rejected grant only while that grant remains current. [Platform protocol](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/account/deepseek-account/src/protocol.ts)

The existing model listing cache schedules a refresh after a load settles. The next read resolves current settings and credentials. Account changes invalidate the cache and its timer. The client notification queue follows the server's poll interval and reports presentation, action and dismissal as separate events. [Listing cache](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/llm/llm-deepseek/src/listing-cache.ts) [Notification controller](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/client/ui-account-notifications/src/client/notification-controller.ts)

## Alternatives considered

**Add a second account plugin.** The current authorization service already owns the grant and its revision. Sharing its lifetime synchronizes profile, wallet, notifications and model-list invalidation on sign-out.

## Consequences

The Platform and Harness endpoints are separate origins. The configuration supplies both destinations and the HTTP client refuses redirects. Notice interaction reports may change server-side consumption. Local expiry and account cleanup remove the card without reporting dismissal. The browser's fallback poll interval comes from the existing `deepseek-account` settings.

## Verification

The [HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-deepseek-account-details.rs) uses separate Platform and Harness fixtures and verifies account identity, independent reads, exact decimal strings, safe notifications, and expired or replaced grants. The [application snapshot](../../../../apps/desktop-rust/tests/snapshots/native-deepseek-account-details.json) records the normalized outcomes. [Executed checks](../../../tasks/rust-core-plugin-parity.md#native-deepseek-platform-data-and-catalog-refresh)
