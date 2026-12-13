# Agent Note: Check HTML in the Windows file Preview before delivery

Status: implemented

Date: 2026-12-13

## Problem

An HTML page referenced Three.js on jsDelivr. Syntax validation succeeded but Preview blocked the script under both the response policy and the WebView2 resource filter. The page caught the resulting reference error and suggested checking WebGL. A successful delivery declaration gave the Agent no opportunity to repair the page.

## Decision

[Preview resources](../../../../apps/desktop-rust/src/preview_assets.rs) defines local files and checks external URLs. The [Agent review](../../../../apps/desktop-rust/src/host_preview_review.rs) separates inspection from execution. With Browser permission and HTTP fetch available, the Agent supplies exact public HTTPS URLs for one page. The [inspection client](../../../../apps/desktop-rust/src/host_web_preview_script.rs) pins public DNS results, refuses redirects, credentials, queries and non-JavaScript responses, and reports digests and literal pattern counts. The Agent evaluates provenance and risk in the normal tool loop. The session retains one inspection in memory until a decision, another inspection or the end of the turn.

Approval requires a later step, the same document and URL set, and a reason and matching SHA-256 for every script. Denial or uncertainty revokes that document's stored approval for future opens. A private profile file binds approved bytes to the HTML path and contents. Each tab pins the document and rechecked bytes at open. The response policy names the reviewed origins. WebView2 serves only exact script GETs from memory. Other remote requests stay blocked. Reload reopens the files.

The [deliverables consumer](../../../../apps/desktop-rust/src/host_deliverables.rs) supplies guidance only when offered. It uses the existing locked html5ever tokenizer for HTML declarations so comments, raw script text and encoded attributes receive HTML parsing rules. The Host resolves local references relative to the document and checks regular files through the session workspace. A failed file rejects the entire declaration before the [delivery event](../architecture/2026-12-11-native-presented-deliverables.md).

The supervised Host releases the disk lock before Browser consent and rendering. A private request and cancellation ID identify a separate [WebView2 check](../../../../apps/desktop-rust/src/browser_preview_check.rs). It reopens the confined document in an incognito child with the same Preview responses, without the application IPC bridge. The child runs offscreen with animation frames enabled. Fixed error categories return to the model through the ordinary tool result. Diagnostics omit document text, raw console messages and script URLs. Explicit review arguments remain in tool history.

## Alternatives considered

**Trust selected CDNs.** A single host can distribute packages from many publishers. An origin rule also permits different bytes on a later request.

**Execute after automatic scanning.** Literal matches can occur in benign libraries or miss hidden behavior. Agent judgment and a constrained execution environment remain necessary.

**Rely on syntax checks.** Valid JavaScript can still fail during script loading or render an empty canvas.

## Consequences

Inspection contacts the chosen server. Approved code executes in the page and can read accessible local assets. The digest detects changes to stored bytes. It cannot prove publisher identity or prevent deliberate modification of a profile by a local writer. External applications opening the HTML apply their own network policies. Static validation cannot exercise dynamic imports or custom loaders. The Desktop check samples startup and observes drawing calls. Interactive-only canvases or unsupported drawing APIs can fail that test, and a drawing call cannot establish visual quality. Opening a declaration still reads the current file, which can change after validation.

## Verification

The [Host fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-present.rs) exercises unreviewed CDN and invalid URL refusals, a rejected batch, repair and restart replay in Standard, Cordis and Code Mode. An isolated Windows Desktop run used the original Three.js 0.160.0 jsDelivr page and an embedded copy. It also checked static HTML, a local script, missing resources, console errors, uncaught exceptions, a blocked fetch and a blank canvas.
