# Agent Note: Windows Agent network metadata

Status: proposed

Date: 2026-12-05

## Problem

The Electron Browser exposes typed request diagnostics. Windows Agent tabs need comparable request metadata while preserving their assigned controller, current document and origin. Raw Network events can contain credentials and request content that a metadata read does not need.

## Proposal

Add the two existing Network tools to the Windows provider with a first-ready `agentNetworkObservation` capability. Retain sanitized metadata and allowlisted request and response headers in a bounded per-controller state. Verify the current main frame and loader through a fixed frame-tree read under the existing action guard. The usual Browsing permission applies. Both body selections remain explicitly unavailable in Host and native execution.

Keep at most 100 entries and 32 KiB of encoded metadata, accept events up to 64 KiB and cap each complete result at 16 KiB. These limits bound private diagnostics before output artifacts and model projection. Use the shared result-only Browser tool path and canonical session results. Raw event JSON is temporary callback input and is never retained or logged.

Subscribe before initial navigation. Event callbacks capture weak state and signals with an epoch, independently of the borrowed tab inventory. Main-document loader changes, navigation starts and takeover expire observed indexes. Redirect reuse retires the prior index. After manual control, a guarded disable/enable acknowledgement fences queued manual events before capture resumes. Subscription disposal expires its epoch and removes each native registration before controller destruction.

## Alternatives considered

**Raw Electron event retention.** It includes headers and body fields that the scoped metadata operation does not need. Native projection keeps an explicit header allowlist and removes user information, query and fragment from URLs before retention.

**Generic Full CDP.** It requires separate permissions and exposes a broader operation set. The two typed commands use fixed Network enables and frame-tree reads, with no body command or script execution.

**JavaScript regex filtering.** The existing filter accepts regex syntax. A bounded compilation with the already locked Rust regex crate provides predictable matching time and accepts common `i`, `m`, `s` and `u` flags. Unsupported constructs fail explicitly.

## Acceptance criteria

Source tests establish safe headers and URL projection, main-frame and loader attribution, origin isolation, redirect and navigation expiry, suspension, bounded retention and explicit body refusal. Host tests establish first-ready negotiation, requested-tab dispatch, normal permission denial and unchanged legacy tools. A paired hidden WebView2 fixture must establish actual event delivery, no personal-tab effects, cancellation and takeover, native subscription cleanup, and exact model-visible result replay from the session log before Windows acceptance is claimed.

The dedicated `browser-native-network-smoke.mjs` driver binds explicit CLI and native paths to a fresh profile and two owned loopback servers. Its synthetic request data distinguishes safe headers from omitted credential, query and body values. Independent main-document, child-frame, foreign-origin and personal-tab receipts verify the source of each request. Seventeen model phases require expired indexes after navigation and takeover and exact replay of all 25 tool results. Protocol tests execute the scripted model exchanges without WebView2. The driver requires execution against a matching built native executable for runtime evidence.

## Risks

This implements metadata and safe headers only. Request and response body policy and execution remain substantive work. The current source checks do not establish native COM compilation, packaged behavior or Windows acceptance. Query filtering operates on sanitized URLs, so it cannot search omitted values. Child frames, workers and requests without a known loader are outside this scope. Native event ordering can omit an initial document request when navigation-start invalidation follows its request event. Subsequent same-document Fetch and XHR events remain observable.
