# Agent Note: Windows website consent belongs to the personal tab

Status: implemented

## Problem

Camera and microphone parity requires identifying the requesting website independently of the visible address. A user gesture does not establish consent, and an Agent Browsing approval does not authorize capture. Pending decisions must lose authority when their document, tab, window or saved policy changes.

## Decision

The [WebView2 permission owner](../../../../apps/desktop-rust/src/browser_platform_permissions.rs) handles only camera, microphone, location and notifications. Exact-origin profile settings enable a separate native confirmation, whose default answer is No. All permissions default to Block. Grants require a secure origin, a native user gesture, the selected visible personal tab in the foreground trusted window and a current document. Agent tabs, frames and other permission kinds are denied. Frame handlers also cover descendant frames. A frame-handler installation failure disables grants for the affected tab.

Native callbacks take a WebView2 deferral and post modal UI after the callback returns. The completion guard releases every decision. Consent rechecks document identity, ownership, settings revision and persisted eligibility after the dialog. Responses set `SavesInProfile=false`. Settings changes invalidate pending responses across windows and replace personal documents that used permission with `about:blank` to stop active capture. The browser permits that blank navigation only through its internal reset flag.

## Alternatives considered

**Use the Wry permission callback.** It provides a permission kind without the requesting URI, document identity or deferral, so it cannot bind consent to the correct website.

**Grant from the saved Allow setting.** The setting enables a request but cannot establish current intent. A separate native confirmation prevents website JavaScript and Agent navigation from inheriting capture consent.

**Revoke only future requests.** Existing streams can continue after a policy change. Replacing the document ends active capture even when navigation access is also blocked.

## Consequences

Personal website permissions remain separate from chat and Agent approvals. Rules persist across restart, while browser permission responses do not persist in the WebView2 profile. Chromium may reuse permission inside a currently granted document. Updating that site's rule discards the document and may lose unsaved form input. Windows privacy settings and service availability remain authoritative for physical capture, geolocation and notification delivery.

The [native fixture](../../../../apps/desktop-rust/tests/browser-platform-smoke.mjs) uses disposable loopback pages, fake camera/microphone devices, native Yes/No answers and a saved outcome snapshot. It covers rejection, consent, frame denial and document revocation. UI tests exercise saved choices and rejected drafts. Native compile and exact-window fixture execution remain required acceptance checks before release. The [WebKit permission and rollback note](../testing/2026-12-02-rust-browser-permissions-and-rollback.md) remains authoritative for Linux capture denial and legacy account retention.
