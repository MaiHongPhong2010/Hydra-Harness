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

Bounded native Cargo check passed with MSVC14.44 x64 and shared target `D:/hydra-link-target`, explicitly coordinated with the owning thread. Diagnostics are outside the repository at `D:/HydraWindowsIframeForms/native-check.log`. The candidate remains unvalidated in a real WebView2 session.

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
- Full `pnpm run doc-sync` and `pnpm run lint` stopped before their scripts because pnpm attempted to revalidate the linked dependency tree and refused a modules purge without TTY. No dependency reinstall or hook bypass was performed. The direct owner checks above are the available documentation evidence; full gates remain pending in a standalone release checkout.

## Next Actions

Commit the isolated candidate, prepare an exact native artifact and hidden fixture, then coordinate real hidden WebView2 and assembled transcript validation. Prove page-side input/change values separately from trusted input, preserve user focus/personal selection, and reject foreign/opaque/replaced/reloaded frames and takeover/return. Real native acceptance is pending; no release or installed-app claim is justified yet.
