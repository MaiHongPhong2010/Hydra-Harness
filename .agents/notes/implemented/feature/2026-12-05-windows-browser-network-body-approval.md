# Agent Note: Windows Browser body approval

Status: implemented

Date: 2026-12-05

## Problem

Windows Network metadata deliberately excludes raw POST and response bodies. The existing Browsing decision can remain Allow across many reads, while a body may contain private page data. Matching the Electron body operation requires an explicit decision with its own request identity. The [metadata decision](../../implemented/feature/2026-12-05-windows-browser-network-observation.md) owns the retained request projection and subscription lifetime.

## Decision

The metadata operation keeps its header allowlist. A body-capable native connection advertises a separate first-ready capability. Before asking for one-use approval, the Host obtains a permit for the selected body and a sanitized source URL. The permit binds the native connection, assigned tab, same-origin main document and loader, control revision, observed request index, body part and retention epoch. Native execution consumes the permit once and verifies the retained request before and after one fixed Network body method. The raw protocol request id stays native. Losing a current tracked observer identity suspends capture and clears indexes, permits and receipts. Null, unreadable, malformed or oversized observer input cannot preserve body authority. The subscription epoch remains available for the authorized disable/enable restart, while the monotonic index counter prevents consumed permits from reviving after capture resumes. After a successful read, a bounded receipt retains only its source identity. The final metadata dispatch verifies that identity before and after metadata assembly and consumes the receipt. A changed source or failed confirmation withholds the body rather than returning it with an observation error.

The Host requests approval even with Browsing set to Allow. Disabling Browser control or changing its Browsing policy invalidates pending body authorization through a settings observation. Navigation, takeover, redirect replacement, connection replacement and retention expiry revoke the native source. A denied or cancelled request releases no body bytes to the model.

Only text/plain and application JSON with positive matching wire-header clearance are eligible for either body part. Missing, early, malformed, credential-bearing or contradictory wire metadata keeps the body unavailable. Duplicate observations revoke an outstanding permit and its completed receipt. Failed transfers, binary or invalid UTF-8 data, oversized results and unavailable bodies are refused. POST reads require a Content-Length at most 16 KiB from a matching requestWillBeSentExtraInfo event because their protocol method accepts no byte limit. The fixed event subscription retains only size and credential-presence flags on an already verified same-origin POST. It drops early and unmatched events and rejects duplicate or redirect evidence. Missing size evidence keeps the read unavailable. Network maxPostDataSize remains zero. Redirected or reused request ids cannot supply body approvals. Native protocol input is bounded at 64 KiB and the complete projected result at 16 KiB. The event ledger retains sanitized metadata and eligibility flags. It retains neither raw body values nor raw event objects. Approved text follows the existing Browser tool output, artifact and canonical session-result path.

## Alternatives considered

**Reuse a standing Browsing decision.** A metadata grant would then authorize private body data without identifying the selected request or part.

**Expose raw CDP.** Arbitrary methods and caller-supplied request ids bypass the retained same-origin request identity.

**Retain POST payloads from Network events.** Keeping only a has-body flag avoids collecting body text before approval. Fixed body methods retrieve approved content on demand.

## Verification

Source tests cover single-use permits, connection and document binding, redirects, retention, captured credential headers, response readiness, MIME restrictions, decoding, observer identity loss and complete-result bounds. Host tests cover first-ready negotiation, one-use approval, malformed targets, denial, cancellation, policy round trips, final metadata races and result formatting. The hidden [body fixture](../../../../apps/desktop-rust/tests/browser-native-network-body-smoke.mjs) uses the real Host tools and loopback provider, drives one-use approval cards, preserves the personal-tab selection, and compares model results with the durable session log. Its cross-platform oracle rejects private fields and checks the complete scenario. The optional body receipt barrier runs only with the hidden loopback fixture and its fixed document. It holds the final native metadata read after body retrieval, then requires real Agent takeover to produce a model-visible refusal before release. This witnesses final receipt delivery, not a held body protocol callback.

The checksum-verified Windows x64 [Network Preview 3 release](https://github.com/MaiHongPhong2010/Hydra-Harness/releases/tag/rust-desktop-v0.1.1-browser-agent-network.3) contains exact source `945ec7bbb13a56fdebb647e21b4e244bfb44858d`. Its extracted stock package passes 26 headless cases: 23 inherited Browser/Host cases, approved Body, Network lifecycle and ordinary session cancellation. The real hidden WebView2 Body run returns approved response and POST text, refuses eight reads, records nine one-use approvals, preserves the personal tab, witnesses final-receipt takeover and replays all 29 model-visible results. Lifecycle replay covers 40 results and session cancellation covers 27. Each suite removes its private profiles and leaves no owned processes.

The same native and CLI package passes four Ubuntu 22.04 compatibility checks: Windows launcher startup with a WSL Host, assigned-tab ownership, rootfs upload and mounted-drive upload. These checks do not establish Body operations through a WSL Host. Four merged keyless ACP snapshot tests cover the real Body approval exchange and existing Browser turns, including approved response and POST text, the exact denied result and exclusion of private permits from model output. The model provider and page data are synthetic loopback fixtures; no real provider or user records are used.

Private local evidence is retained under `D:/HydraWindowsAgentNetworkBodyRelease/acceptance-final` as four separately sealed suite proofs, under `package-final/wsl-acceptance.result.json` for the compatibility checks, and under `final-build/body-keyless-snapshot.result.json` and `final-build/publish-preview3.log` for ACP and GitHub asset verification. The published Windows ZIP SHA256 is `5099089a33bd476668a7e08a94207db7093e15ce549a3652e4c8e87bf348505d`; the CLI archive SHA256 is `ec67cfee9d99354613c6293be14a207eecddd567fd88cd53f0c98adbf64a573a`.

Earlier failed observations retain distinct meaning: compiled candidate `7d777bb` read the response but refused POST because requestWillBeSent omitted Content-Length, and the resumed-capture fixture failed until it performed an authorized Network read after takeover. Neither is acceptance of the final package. The [official Network definition](https://raw.githubusercontent.com/ChromeDevTools/devtools-protocol/master/pdl/domains/Network.pdl) supplies wire headers in ExtraInfo but permits either event order and absent ExtraInfo; unsupported ordering remains unavailable rather than enabling an unbounded read.

## Consequences

Explicit approval makes bounded private text available without granting arbitrary CDP access or retaining unapproved payloads. Chromium may expire body storage before an approved read; the operation reports that failure. Captured-header filtering does not establish that body contents are public. The per-read approval identifies the private-data access. CEF Body parity, Body operations through a WSL Host, real-provider behavior and a system-pointer/foreground witness are outside this release's Body acceptance. BrowserGym remains paused.
