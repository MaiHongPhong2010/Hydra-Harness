# Agent Note: Windows Agent network metadata

Status: implemented

Date: 2026-12-05

## Problem

The Electron Browser exposes typed request diagnostics. Windows Agent tabs need comparable request metadata while preserving their assigned controller, current document and origin. Raw Network events can contain credentials and request content that a metadata read does not need.

## Decision

The Windows provider registers the two typed Network tools when the controller advertises `agentNetworkObservation` at first ready. A bounded per-controller state retains sanitized metadata and allowlisted request and response headers. A fixed frame-tree read verifies the current main frame and loader under the action guard. Browsing permission applies. Host and native execution reject unapproved body selections. The [body-read decision](2026-12-05-windows-browser-network-body-approval.md) owns the separately approved text operation and its packaged verification.

The controller retains up to 100 entries and 32 KiB of encoded metadata, accepts events up to 64 KiB and caps each complete result at 16 KiB. The shared result-only Browser path records the model-visible result in the session log. Raw events live only within the native callback.

Subscriptions start before initial navigation. Event callbacks capture weak state and signals with an epoch, independently of the borrowed tab inventory. Main-document loader changes, navigation starts and takeover expire observed indexes. Redirect reuse retires the prior index. After manual control, a guarded disable/enable acknowledgement fences queued manual events before capture resumes. Subscription disposal expires its epoch and removes each native registration before controller destruction.

Issued observations are bound to the trusted Host connection as well as the dedicated controller. Its first authorized read can retain current-session events captured before any index was returned. A later connection change suspends and clears those observations, then uses the existing domain acknowledgements before resuming. The index counter remains monotonic through every change, including a return to an earlier sibling connection. This preserves legitimate same-session connections while preventing a retained tab from supplying a prior connection's issued evidence.

## Alternatives considered

**Animation-frame fencing on an invisible controller.** A real hidden WebView2 run delivered a trusted pointer move to the observed button after navigation, with matching focus and geometry, but no press, release or click. The document remained at its initial status and no second request reached any fixture server. A fence alone then exhausted its two-second frame deadline before the first press. Focus emulation changes page visibility without creating the missing compositor frame. Clicks and form fills therefore use the existing non-activating offscreen capture surface, confirm a rendered frame before resolving targets, and retain the normal document, dialog, target and action guards. The geometry guard restores the child bounds and visibility on every exit.

**Raw Electron event retention.** It includes headers and body fields that the scoped metadata operation does not need. Native projection keeps an explicit header allowlist and removes user information, query and fragment from URLs before retention.

**Generic Full CDP.** It requires separate permissions and exposes a broader operation set. Metadata reads use fixed Network enables and frame-tree reads without arbitrary protocol methods or script execution.

**JavaScript regex filtering.** The existing filter accepts regex syntax. A bounded compilation with the already locked Rust regex crate provides predictable matching time and accepts common `i`, `m`, `s` and `u` flags. Unsupported constructs fail explicitly.

## Verification

Source tests establish safe headers and URL projection, main-frame and loader attribution, origin isolation, redirect and navigation expiry, suspension, bounded retention and unapproved body refusal. Host tests establish first-ready negotiation, requested-tab dispatch, normal permission denial and unchanged legacy tools. The paired hidden WebView2 fixture checks event delivery, personal-tab isolation, takeover and exact replay from the session log.

The dedicated `browser-native-network-smoke.mjs` driver binds explicit CLI and native paths to a fresh profile and two owned loopback servers. Its synthetic request data distinguishes safe headers from omitted credential, query and body values. Independent main-document, child-frame, foreign-origin and personal-tab receipts verify the source of each request. Seventeen model phases require expired indexes after navigation and takeover and exact replay of all 25 tool results. Protocol tests execute the scripted model exchanges. The paired fixture uses the matching native executable and Host.

The paired MSVC and hidden WebView2 run passed all 42 model requests and replayed 25 tool results. It received three trusted press/release/click sequences on the actual source button across navigation and return from takeover, with main-document, child-frame, foreign-origin and personal-tab request counts of 3/3/3/1. Credential header names and values, query values and raw bodies were absent from model results. Existing coordinate, form-fill and Resize fixtures passed on the same compositor candidate, including stale targets, pending takeover, real JavaScript dialogs and profile removal. The initial no-frame run and the rejected frame-only candidate remain distinct failed observations. The Windows x64 Network Metadata preview at commit `5fba25c271` passed all 24 cases from the extracted ZIP, including the dedicated Network case and the 23 inherited cases. Ubuntu 22.04 startup, Browser ownership, rootfs upload and mounted upload passed on the same build. [Release and checksums](https://github.com/MaiHongPhong2010/Hydra-Harness/releases/tag/rust-desktop-v0.1.1-browser-agent-network.1)

The optional lifecycle fixture adds a fixed loopback barrier inside a guarded Network read. It holds the actual native callback until the model has received cancellation, takeover or connection-close refusal. A fixture Host entry forwards the existing authenticated pipe and restricts interventions to the current Network call and one same-session replacement connection. Replacement readiness precedes the held old-connection read because native tab storage is temporarily unavailable during an owned protocol wait. The fixture requires expired prior indexes, fresh capture and exact replay of 40 tool results. Its protocol and pure-state tests are separate from required compiled WebView2 execution.

The lifecycle MSVC and hidden WebView2 run completed 68 model requests and replayed all 40 results. Exact native call cancellation, user takeover and old-connection closure each returned refusal before its held callback was released. The replacement connection rejected the prior index and captured a fresh request under a higher index. Five trusted source clicks produced main-document, child-frame, foreign-origin and personal-tab receipts of 5/5/5/1. The private profile was removed and no owned native, Host or WebView2 process remained. Control polling starts after the original connection's native ready event, keeping fixture interventions outside Host module initialization. The Windows x64 release workflow runs this lifecycle mode with explicit extracted-native and built-CLI paths.

The separate `--session-cancel` fixture targets the ordinary Host/session route. It starts cancellation only after the native barrier confirms an in-flight tool read. The Host transport observes the exact scoped cancellation and refusal without injecting either. A bounded reader requires the matching session header, assigned tab and request index, logged Browser cancellation error, and a later user-aborted `turn/end` before releasing the held callback. The next normal turn carries that exact error back to the model and recovers the same tab. The MSVC and hidden WebView2 run passed all 45 model requests and replayed 27 results. Three trusted clicks produced main-document, child-frame, foreign-origin and personal-tab receipts of 3/3/3/1. The private profile was removed and no owned process remained. Source checks also cover passive transport restrictions and incomplete JSONL/Zstandard appends. The Windows x64 workflow runs this mode after the existing lifecycle scenario.

## Consequences

This decision owns metadata and safe headers; the [Body decision](2026-12-05-windows-browser-network-body-approval.md#verification) records the extracted-package lifecycle and session-cancellation acceptance alongside the separately approved body operation. Query matching uses sanitized URLs. Retention is limited to main-frame requests with a known loader. Navigation-start invalidation can discard the initial document request when its event arrives first. Same-document Fetch and XHR remain observable.
