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

Exact `52d6ead153` delivered a trusted click and reported `Clicked element`, while its model-visible tab list retained only the assigned source and no child HTTP request occurred. The `red52-3` negative control passed with its expected fixture exit 1. The clean Windows x64 build at `09c68ee` recorded 275 desktop inputs. The same executable with external fixture `0776864` and stock `52d6ead153` CLI passed the actual private-desktop scenario at `green09-4`.

The accepted fixture observed two background Agent popups, one paused user popup, both background tabs rendered unselected, four trusted source inputs and one trusted explicit child click. Incognito cookies remained shared with the source and the personal profile cookie stayed unchanged. All 12 new model-visible results matched their durable log bytes. The helper recorded one actual loopback shell Origin and three JSON preflights without credential headers. Jobs, private desktops and profiles closed without forced termination. Installed executable and CLI hashes remained unchanged. Exact receipts, input digests, failed fixture attempts and the preserved SDK warning 1412 are bound by `D:/HydraWindowsBrowserPopups/core-popup-acceptance.result.json`.

The fixture uses a dedicated navigation-and-observation setup and reads the [rendered tab output](../../../../packages/browser/tool-browser/src/index.ts). Existing page-actions and page-key rosters remain unchanged. Its manual callback receives native CDP input on the unswitched private desktop. Physical Windows input is outside this proof.

The actual in-flight module passes 16 standalone Windows tests. Its queued guard remains revoked after takeover, cancellation, disconnect, chat change or tab closure, even after control returns and a replacement call binds. A late cancellation retains the replacement call. This is authority-level evidence with plain signal storage.

## Coverage gaps

The real-app proof covers stable source documents and settled takeover. Native queued-callback delivery, explicit cross-origin approval and the packaged approval regression matrix remain outside this accepted scenario. The optional external `--popup-policy` fixture holds the native helper before the explicit navigation request and resolves only that invocation through the ordinary Host approval API. Its second exact loopback origin is admitted only in the hidden Agent fixture with the fixed popup flag, retaining the History fixture's URL and Host checks. The first policy attempt stopped at the existing History-only phase check before any Agent or website request. The rebuilt `61288df` attempt reached both Agent children and blocked the implicit foreign popup, then timed out at its first explicit approval. Both private runtimes closed without forced termination. Receipts remain in `green09-policy-1` and `green612-policy-2`. The public connection route requires a WebSocket upgrade and returns 426 to the attempted SSE subscription. The external helper opens the ordinary WebSocket with the exact loopback Origin and verifies explicit Ask settings before releasing the model action. It denies redirects and reports transport failures through its held response. Actual explicit-navigation approval remains unverified.

The WebSocket fixture with Ask configured from startup reached its first trusted Agent click and child HTTP request, then stopped without returning that click's result. Its approval transport had not started. `green612-policy-3` retains that separate failure and clean Job/Desktop teardown. Temp removal failed with EPERM, so its owned profile remains read-only and strict-temp verification is incomplete. The recovered durable log contains an allowed-once click decision followed by no click result or `browser_open_tab` call. Failure diagnostics capture bounded tool and approval events before cleanup.

The passive IPC trace on exact `61288df` returned the approved click ACK, its trailing state ACK and the durable click result. It also recorded separate rejected and allowed-once decisions for the exact foreign URL and one corresponding incognito page request. That run stopped because the fixture required unchanged page text to reappear in a compact wait result. The assertion requires `Wait completed` and the exact complete tab URL, title and observation id. The fixture retains all foreign method/path receipts and a strict zero count for refused or unknown requests. Its explicit page provides an inline favicon. `green612-policy-trace-1/diagnostic-proof.result.json` seals the failed trace and strict temp cleanup. The earlier missing click result remains unreproduced, and full policy acceptance remains pending.
