# Agent Note: Windows Browser body approval

Status: proposed

Date: 2026-12-05

## Problem

Windows Network metadata deliberately excludes raw POST and response bodies. The existing Browsing decision can remain Allow across many reads, while a body may contain private page data. Matching the Electron body operation requires an explicit decision with its own request identity. The [metadata proposal](../../implemented/feature/2026-12-05-windows-browser-network-observation.md) owns the retained request projection and subscription lifetime.

## Proposal

Keep the metadata operation and its header allowlist. A body-capable native connection advertises a separate first-ready capability. Before asking for one-use approval, the Host obtains a permit for the selected body and a sanitized source URL. The permit binds the native connection, assigned tab, same-origin main document and loader, control revision, observed request index, body part and retention epoch. Native execution consumes the permit once and verifies the retained request before and after one fixed Network body method. The raw protocol request id stays native. After a successful read, a bounded receipt retains only its source identity. The final metadata dispatch verifies that identity before and after metadata assembly and consumes the receipt. A changed source or failed confirmation withholds the body rather than returning it with an observation error.

The Host requests approval even with Browsing set to Allow. Disabling Browser control or changing its Browsing policy invalidates pending body authorization through a settings observation. Navigation, takeover, redirect replacement, connection replacement and retention expiry revoke the native source. A denied or cancelled request releases no body bytes to the model.

Allow text/plain and application JSON. Reject captured credential-bearing headers, failed transfers, binary or invalid UTF-8 data, oversized results and unavailable bodies. POST reads require a known captured Content-Length at most 16 KiB because their protocol method accepts no byte limit. Native protocol input is bounded at 64 KiB and the complete projected result at 16 KiB. The event ledger retains sanitized metadata and eligibility flags. It retains neither raw body values nor raw event objects. Approved text follows the existing Browser tool output, artifact and canonical session-result path.

## Alternatives considered

**Reuse a standing Browsing decision.** A metadata grant would then authorize private body data without identifying the selected request or part.

**Expose raw CDP.** Arbitrary methods and caller-supplied request ids bypass the retained same-origin request identity.

**Retain POST payloads from Network events.** Keeping only a has-body flag avoids collecting body text before approval. Fixed body methods retrieve approved content on demand.

## Acceptance criteria

Source tests cover single-use permits, connection and document binding, redirects, retention, captured credential headers, response readiness, MIME restrictions, decoding and complete-result bounds. Host tests cover first-ready negotiation, one-use approval, malformed targets, denial, cancellation, policy round trips, final metadata races and result formatting. The hidden body fixture uses the real Host tools and loopback provider, drives one-use approval cards, preserves the personal-tab selection, and compares model results with the durable session log. Its cross-platform oracle rejects private fields and checks the complete scenario. The optional body receipt barrier runs only with the hidden loopback fixture and its fixed document. It holds the final native metadata read after body retrieval, then requires real Agent takeover to produce a model-visible refusal before release. This witnesses final receipt delivery, not a held body protocol callback. The real WebView2 controller and assembled model/session replay require independent runtime acceptance before release.

## Risks

Chromium may expire body storage before an approved read. The operation reports that failure. Captured-header filtering covers headers present in the subscribed protocol events and does not establish that body contents are public. The per-read approval identifies the private-data access. The source tests do not establish actual WebView2 body delivery or packaged compatibility.
