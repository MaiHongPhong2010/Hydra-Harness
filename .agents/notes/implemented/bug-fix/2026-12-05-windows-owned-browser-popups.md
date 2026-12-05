# Agent Note: Isolated gesture popups in Windows Browser tabs

Status: implemented

## Problem

An Agent's trusted click or key can request a new website window. Its destination must keep the source's isolated session profile without replacing the assigned tab or selecting over a personal tab. A user taking over that Agent page also needs its popup to retain the isolated profile and manual control.

## Decision

The engine popup route stays denied. A separate handler admits one HTTP(S) main-frame popup during a trusted native input permit. It verifies WebView2's original source frame, captured URL, document, control revision, owning session and original revocable call. Agent destinations require the source's exact approved origin and current site policy. The owning action consumes the request before its native lease finishes.

The child is created blank, hidden, unfocused and unselected in the same session's incognito profile. Authority and source checks precede URL loading. Creation leaves personal selection and the assigned Agent tab unchanged throughout. The action message names the new tab, which requires explicit selection or targeting. Missing popup-specific source evidence keeps the popup denied and preserves the existing click or key action.

A user-initiated popup from a visible taken-over Agent page keeps that isolated profile and starts paused. That explicit user gesture can select its child while the Agent assignment stays on the source. Each taken-over page requires an explicit Return control. Agent operations remain blocked while any owned page is paused. Personal pages retain their [manual popup commands](../architecture/2026-12-05-windows-browser-manual-page-commands.md).

## Alternatives considered

**Reuse the personal popup command.** It creates a normal personal-profile tab. An Agent destination needs its isolated session profile during takeover as well as automation.

**Create a selected child and restore selection.** WebView2 creation pumps callbacks. The creation path must leave selection unchanged throughout Agent popup admission.

**Drain after the native call finishes.** The lease revokes its authority on completion. Admission consumes the queued request while that original call remains valid.

## Consequences

Admission is restricted to the main frame and one queued destination per input action. Cross-origin Agent destinations require the ordinary explicit navigation approval flow. The paused user child adds another page that must be returned explicitly. Unsupported frame attribution leaves the engine popup denied.

## Verification

Exact `52d6ead153` delivered a trusted click and reported `Clicked element`, while its model-visible tab list retained only the assigned source and no child HTTP request occurred. The `red52-3` negative control passed with expected fixture exit 1. Native `09c68ee` passed the original core scenario. The clean Windows x64 build at `61288df` recorded 278 desktop inputs. Its compiled inputs remain identical at fixture `ae7929b`, which passed the complete core and policy scenario with stock `52d6ead153` CLI.

The accepted `green612-policy-complete-1` run observed two background Agent popups, one paused user popup, two rendered unselected child tabs, four trusted source inputs and one trusted explicit child click. Source assignment and personal selection remained unchanged. Incognito cookies stayed shared with the source and the personal profile cookie stayed unchanged. All 20 model-visible results matched their durable log bytes, and both explicit approval pairs belonged to that same session log.

The normal WebSocket subscription opened with the exact loopback Origin before each explicit foreign action. The fixture verified Ask settings, rejected the first invocation and accepted only the second invocation's exact session, call id and URL. Rejection retained the source with no page request. The only foreign request was an approved GET to that exact case URL, retaining the Agent cookie. Refused and unknown destinations received zero requests. Both redirects and incorrect invocation identities are rejected by the fixture's focused tests.

All 91 passive IPC records are retained. Jobs, private desktops and profiles closed without forced termination, both private temp roots were empty, and installed executable and CLI hashes remained unchanged. `D:/HydraWindowsBrowserPopups/complete-popup-policy-acceptance.result.json` binds the source, executable, archived fixture inputs, complete result, IPC trace and preserved SDK warning 1412. Standalone Windows tests cover 16 in-flight cases and two fixture-origin cases. The 18 focused Node tests include compact-wait, origin, redirect, invocation and durable-replay negatives.

## Retained evidence

The policy fixture requires the public WebSocket carrier. The public connection route returns 426 to an SSE subscription. Its explicit page uses an inline favicon and records every foreign method/path while retaining a strict zero count for unrequested destinations. Compact waits verify the completed action and exact tab metadata because unchanged page text may be omitted.

The earlier `green612-policy-3` run received an allowed-once click decision and a child HTTP request, then stopped without a click result. Its owned profile remains read-only after EPERM cleanup, so that run failed strict-temp verification. The passive diagnostic and complete controlled run both returned the click ACK, trailing state ACK and durable result. The earlier stall remains historical evidence and was not reproduced in those runs. Failed fixture and diagnostic receipts remain alongside the successful receipts.

## Coverage gaps

The fixture uses native CDP input on an unswitched private desktop. Physical Windows input and native queued-callback delivery remain outside this proof. The actual in-flight module rejects stored authority after takeover, cancellation, disconnect, chat change or tab closure, including after control returns and a replacement call binds. Each released ZIP requires Windows artifact gates and WSL compatibility checks against its exact extracted files.
