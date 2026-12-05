# Agent Note: Windows Browser body approval

Status: proposed

Date: 2026-12-05

## Problem

Windows Network metadata deliberately excludes raw POST and response bodies. The existing Browsing decision can remain Allow across many reads, while a body may contain private page data. Matching the Electron body operation requires an explicit decision with its own request identity. The [metadata decision](../../implemented/feature/2026-12-05-windows-browser-network-observation.md) owns the retained request projection and subscription lifetime.

## Proposal

Keep the metadata operation and its header allowlist. A body-capable native connection advertises a separate first-ready capability. Before asking for one-use approval, the Host obtains a permit for the selected body and a sanitized source URL. The permit binds the native connection, assigned tab, same-origin main document and loader, control revision, observed request index, body part and retention epoch. Native execution consumes the permit once and verifies the retained request before and after one fixed Network body method. The raw protocol request id stays native. Losing a current tracked observer identity suspends capture and clears indexes, permits and receipts. Null, unreadable, malformed or oversized observer input cannot preserve body authority. The subscription epoch remains available for the authorized disable/enable restart, while the monotonic index counter prevents consumed permits from reviving after capture resumes. After a successful read, a bounded receipt retains only its source identity. The final metadata dispatch verifies that identity before and after metadata assembly and consumes the receipt. A changed source or failed confirmation withholds the body rather than returning it with an observation error.

The Host requests approval even with Browsing set to Allow. Disabling Browser control or changing its Browsing policy invalidates pending body authorization through a settings observation. Navigation, takeover, redirect replacement, connection replacement and retention expiry revoke the native source. A denied or cancelled request releases no body bytes to the model.

Allow text/plain and application JSON only after positive matching wire-header clearance for either body part. Missing, early, malformed, credential-bearing or contradictory wire metadata keeps the body unavailable. Duplicate observations revoke an outstanding permit and its completed receipt. Reject failed transfers, binary or invalid UTF-8 data, oversized results and unavailable bodies. POST reads require a Content-Length at most 16 KiB from a matching requestWillBeSentExtraInfo event because their protocol method accepts no byte limit. The fixed event subscription retains only size and credential-presence flags on an already verified same-origin POST. It drops early and unmatched events and rejects duplicate or redirect evidence. Missing size evidence keeps the read unavailable. Network maxPostDataSize remains zero. Redirected or reused request ids cannot supply body approvals. Native protocol input is bounded at 64 KiB and the complete projected result at 16 KiB. The event ledger retains sanitized metadata and eligibility flags. It retains neither raw body values nor raw event objects. Approved text follows the existing Browser tool output, artifact and canonical session-result path.

## Alternatives considered

**Reuse a standing Browsing decision.** A metadata grant would then authorize private body data without identifying the selected request or part.

**Expose raw CDP.** Arbitrary methods and caller-supplied request ids bypass the retained same-origin request identity.

**Retain POST payloads from Network events.** Keeping only a has-body flag avoids collecting body text before approval. Fixed body methods retrieve approved content on demand.

## Acceptance criteria

Source tests cover single-use permits, connection and document binding, redirects, retention, captured credential headers, response readiness, MIME restrictions, decoding and complete-result bounds. Host tests cover first-ready negotiation, one-use approval, malformed targets, denial, cancellation, policy round trips, final metadata races and result formatting. The hidden body fixture uses the real Host tools and loopback provider, drives one-use approval cards, preserves the personal-tab selection, and compares model results with the durable session log. Its cross-platform oracle rejects private fields and checks the complete scenario. The optional body receipt barrier runs only with the hidden loopback fixture and its fixed document. It holds the final native metadata read after body retrieval, then requires real Agent takeover to produce a model-visible refusal before release. This witnesses final receipt delivery, not a held body protocol callback. A fresh official package and its extracted Windows/WSL checks remain required before release.

The first compiled candidate at 7d777bb read an approved response through hidden WebView2, then refused POST because requestWillBeSent omitted Content-Length. The run remains a failure, not acceptance. The [official Network definition](https://raw.githubusercontent.com/ChromeDevTools/devtools-protocol/master/pdl/domains/Network.pdl) provides actual wire headers in ExtraInfo but permits either event order and absent ExtraInfo; unsupported ordering therefore remains unavailable rather than enabling an unbounded read.

## Verification

The isolated Windows x64 run passes with native source a6e425a and external fixture d7f6b07. The two changed fixture files have no native or provider source changes. The matched scoped Host uses two rebuilt Browser packages over the immutable 5fba CLI. The real hidden WebView2 controller returns an approved request and response body, refuses eight body reads, records nine one-use approvals and replays all 29 model-visible results exactly from the durable session log. Personal-tab selection remains unchanged and the private profile is removed. The receipt barrier proves takeover after body retrieval but before final metadata release. Its provider is synthetic loopback, with no real model or user records.

The resumed-capture failure remains separate evidence: takeover pauses capture, so the external fixture performs an authorized Network read before collecting new requests. Source checks cover 20 state cases, two body-decoder cases, 356 Host/tool cases and nine body-oracle/wiring cases. This candidate has not passed a fresh official package build or its full extracted-package checks.

## Risks

Chromium may expire body storage before an approved read. The operation reports that failure. Captured-header filtering covers headers present in the subscribed protocol events and does not establish that body contents are public. The per-read approval identifies the private-data access. The scoped Host overlay and isolated native run do not establish fresh packaged compatibility. The keyless browser-native-body-turn ACP scenario complements the platform-specific replay with real one-use approval exchanges, approved response and POST text, an exact rejected result and private-permit exclusion. The integrated 6237559 source with wire clearance passes the same full 29-result hidden run using a matching scoped Host. The observer-loss change needs a new combined-source native build and runtime acceptance; the sealed 6237559 and a6e/d7f runs remain evidence for their exact earlier sources.
