# Agent Note: Run an opt-in CEF Agent Browser from Rust Desktop

Status: implemented

## Problem

The lab worker implements native browser operations, but the lab launcher relies on a Node controller. Rust Desktop needs to own the worker without giving websites access to the local Host. Sending every element after each action and compiling unchanged presets on each step also add work to repeated Browser calls.

## Decision

The [native Desktop](../../../../apps/desktop-rust/README.md#other-native-entry-points) selects CEF explicitly on Windows x64. The shared Browser plugin selects operations by backend. The Host admits the Browser provider only when a supervised launch supplies a validated transport and the plugin is enabled. Platform checks belong to the Desktop that creates the transport. Repeating those checks during Host composition suppressed the real pipe protocol in Linux and macOS tests. Unsupervised launches and migration inventories have no transport. The [native package](../../../../apps/desktop-rust/CEF.md) contains the paired executables, built frontend and an explicit list of CEF runtime files. The Rust Host still applies live plugin settings, model image support, approval, cancellation, research limits and session logging.

The [pane](../../../../apps/desktop-rust/src/browser_cef.rs) binds a worker to a trusted window, conversation and private connection. It maps worker tab IDs to distinct UI IDs and derives a separate profile directory per conversation. The existing supervisor owns process containment. The [transport](../../../../apps/desktop-rust/src/cef_process.rs) checks the worker PID, HWND and reserved port before attaching the surface. Takeover revokes pending work. Disconnect, conversation changes and window closure retire the worker. The [callback handler](../../../../apps/desktop-rust/src/rust_host_browser_callbacks.rs) routes site requests and PageAgent model calls through the bound conversation. A connection owns the listener. The active turn owns the model route. Returning control starts a fresh generation and leaves previous actions revoked.

[Upload staging](../../../../apps/desktop-rust/src/rust_host_browser_transfer.rs) snapshots confined workspace files and uses a single-use ticket for the target input and origin. A [local ledger](../../../../apps/desktop-rust/src/browser_cef_history.rs) keeps per-profile history and private download receipts. PageAgent records model inputs before sending them. A [delegated task](../../../../apps/desktop-rust/src/rust_host_browser_delegation.rs) gives its child only the assigned tab and structured output. The parent rechecks evidence before reporting it. The Windows MSVC Host reserves 8 MiB of virtual stack for nested admission. Its 1 MiB default overflowed on the unoptimized child path. Initial committed stack size stays unchanged.

Script capability requires a worker that acknowledges document pinning. Debugging requests bind approval to a specific tab, origin and document or CDP scope. Revoking control cancels outstanding requests. Generic site access never grants debugging permission.

The [CEF worker](../../../../packages/experimental/browser-lab/cef-worker/src/protected_host.rs) reserves the Host port across hostnames, including resource loads, redirects, worker requests and socket resolution. Older workers without the matching acknowledgement cannot start in this mode. The standalone lab keeps its previous request context when no port is supplied.

The [Host](../../../../apps/desktop-rust/src/rust_host_composition_runtime.rs) reuses one environment for matching composition sections, model selection, plugin availability, Browser and language server settings. Each environment retains its latest successful Agent plan by preset ID, source text and disabled providers. Settings and permission checks remain live. The last tool result shares a durable frame with step completion when no intervening context is pending.

The [observation formatter](../../../../apps/desktop-rust/src/rust_host_browser_observation.rs) compares an action against a complete page retained in the session context. The connection, tab, document and URL must match. A changed document, missing baseline, ambiguous element ordering or oversized change returns a bounded page. Scoped snapshots and truncated results cannot become baselines. A settled action requires one follow-up read.

Chromium can expose one link as a control, a static label and an inline text box. The [compact snapshot](../../../../packages/experimental/browser-lab/cef-worker/src/browser/gesture.rs) applies the search projection's label filter before counting rows. Keeping those copies exhausted the worker's line budget on a 50-link page and forced a full observation after each click. Matching by parent preserves separate controls with the same name.

## Alternatives considered

**Run the Node controller as a sidecar.** This retains a second Host runtime and two owners for Browser policy and lifecycle.

**Enable CEF for every Windows tab.** This requires distributing Chromium with every installation and replacing the existing manual browsing and login recovery behavior.

**Remember the previous page outside the visible transcript.** After context pruning, the model could receive a change without the original controls.

## Consequences

The opt-in installation needs a matching sandboxed CEF runtime. CEF and WebView2 keep separate logins. Reserving a port also excludes unrelated remote services on the same port. The native lab uses one bounded page region with continuations and a separate evidence file. It does not import legacy SQLite records. The standalone Node CLI and lab launcher still consume their own controller.

## Verification

The [Host fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-browser-cef.rs) check the default catalog, opt-in debugging, denied requests, changed targets and approval revocation. [Observation replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-browser.rs) checks retained baselines and reconnection. The [Windows smoke](../../../../apps/desktop-rust/tests/browser-cef-native-smoke.py) checks the real worker, trusted input, takeover, tabs, captures and process exit on a private desktop. The [network fixture](../../../../packages/experimental/browser-lab/tests/cef-host-isolation.py) exercises reserved and allowed destinations.
