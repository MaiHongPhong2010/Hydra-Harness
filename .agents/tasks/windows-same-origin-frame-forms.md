# Task: Windows same-origin iframe forms

Status: in_progress
Updated: 2026-12-06

## Objective

Add explicit direct-child same-origin HTTP(S) iframe targeting for text/textarea and native-select form actions on Windows WebView2, retaining the assigned tab and document authority.

## Scope and Constraints

Isolated `D:/hif-form`, branch `feat/windows-same-origin-frame-forms`, base `52d6ead15397b2728ba24dae917e544179ebbb0c`. Do not change the popup worktree, installed app, CEF default or release artifacts. No app, WSL, model or browser runtime until coordinated with the owning thread. No cross-origin, nested frame, pointer, checked-state or editable-region support in this slice.

## Completed

- Added one-frame CSS selector parsing and sequential batch planning without root-document fallback.
- Added retained owner, root/child loader, main document, current control revision and authority checks around fixed native CDP calls.
- Restricted child form execution to text-like inputs, textareas and native selects using the existing DOM event semantics.
- Retained a fixed child-world callable so field writes cannot retarget a reused numeric context ID; synchronous captured Document/root/URL checks run before field execution.
- Node child-realm and existing action suites: 13/13 passed, including same-loader Document/root replacement.
- Standalone shipping Rust selector/identity module: 2/2 passed.
- Scoped active-note audit retains the top-document form and Rust Desktop decisions; no active note is fully superseded.

## Current State

The 201a candidate built successfully and ran two owned hidden WebView2 fixtures. Runtime2 preserved 13 exact provider text/call identities against durable results and actual page states through the first root invalidation. Replacing the iframe owner then exposed E_INVALIDARG instead of the public refresh message. A scoped source correction checks frame and root-owner identity before native node handles and normalizes an operation failure only after positive invalidation readback. Its exact rebuild and full native acceptance remain pending. The original 201a native and both runtime receipts remain unchanged outside this checkout.

The external replay fixture also mislabeled structured `Action failed` values as thrown tool errors. Those two actual durable flags are false; the provider sends no isError bit. Provider messages and durable flag expectations are tracked separately in the follow-up fixture. No shared Host change is required.

## Relevant Files

- `apps/desktop-rust/src/browser_agent_frame_forms.rs`
- `apps/desktop-rust/src/browser_frame_form_target.rs`
- `apps/desktop-rust/src/browser_agent_frame_owner.js`
- `apps/desktop-rust/src/browser_platform_agent.rs`
- `apps/desktop-rust/src/browser_agent_page.js`
- `apps/desktop-rust/tests/browser-agent-frame-forms.test.mjs`

## Verification

- `node --test apps/desktop-rust/tests/browser-agent-frame-forms.test.mjs apps/desktop-rust/tests/browser-agent-actions.test.mjs`: 13 passed.
- `rustc @D:/HydraWindowsIframeForms/frame-form-rustc.args` and its resulting test executable: 2 passed using the warmed serde_json library, no Cargo build.
- `git diff --check`: passed.
- `cargo check --locked --release --manifest-path apps/desktop-rust/Cargo.toml --features desktop --bin hydra-desktop-rust --jobs 1`: passed with MSVC14.44 x64, 45.78 seconds.
- `verify-agent-note-format`, `verify-md-wrap`, `verify-doc-budgets`: passed.
- `verify-md-links`: 1,289 files passed.
- Scoped invalidation readback tests: 3 passed, including unrelated/unknown native failure preservation and revoked authority precedence. Existing DOM/action tests remain 13 passed.
- Full `pnpm run doc-sync` and `pnpm run lint` stopped before their scripts because pnpm attempted to revalidate the linked dependency tree and refused a modules purge without TTY. No dependency reinstall or hook bypass was performed. The direct owner checks above are the available documentation evidence; full gates remain pending in a standalone release checkout.

## Next Actions

Commit and rebuild the readback correction in a separate candidate directory. Preserve the 201a source/artifacts and raw runtime2 failure. Finalize the portable external fixture with exact provider replay, explicit durable flags and strict stale refusal; coordinate another real hidden run before integration with the accepted popup source. No installed-app, release or complete iframe parity claim is justified yet.
