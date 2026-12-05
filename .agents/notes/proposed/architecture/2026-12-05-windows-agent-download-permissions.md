# Agent Note: Connection-bound Windows Agent downloads

Status: proposed

## Problem

Windows user tabs have a verified staged download path, but an Agent tab must not inherit that user's native approval or file destination authority. The Host already owns Downloads approvals; the native bridge currently requires ordinary call IDs and therefore drops the id-less permission response and cancellation messages used by that approval protocol.

## Proposal

Reuse `browser:permission` with kind `download`, canonical source origin and sanitized filename. Its `browser_permission_response` receipt authorizes only `choice: once` on the exact authenticated connection that emitted the request. Capture the owning chat, window, tab, document, page origin, policy and revocation revision before asking. Bind a page only when one connection owns its chat in that window, and deny existing grants if a competing connection appears.

Control and policy changes, replacement documents, takeover, caller cancellation, chat/window/tab closure and disconnect withdraw unanswered requests and invalidate in-flight grants. A native download can outlive the click's reply and its tool-call abort listener. The Host therefore also revokes detached transfers on the owning session's aborted `turn/end`, using the existing cancellation protocol with an acknowledged private request. Forward `controlEnabled` through the existing private settings update so native revocation does not depend on the next model tool call. An absent or malformed control/policy snapshot denies Agent transfers.

Keep user downloads on the existing native chooser path. Agent approval uses the owning chat and does not occupy that chooser while waiting. After approval, use only the saved directory or a path selected by the user in the owned Save As dialog. Keep the verified unique temporary files and no-replace final publisher. Complete WebView2 event handlers before waiting for the Host or opening modal UI. A completed Agent transfer queues publication outside its event callback and rechecks Host settings and captured ownership before moving the file.

Keep one bounded observation for the latest download attempt in each connection-owned page. Record denial and cancellation at the native outcome paths, and append only fixed text to that document's Browser-state footer. A fresh attempt clears the previous outcome; late callbacks cannot replace the current attempt or a successful publication. Connection replacement, ambiguous ownership and page closure withhold the observation. Do not project shared UI status, persisted receipts, source URLs, filenames, destination paths or native error text into model context. UI receipts and publication rules retain their existing behavior. The model formatter preserves at most one exact fixed download-outcome line when snapshots are omitted or rendered as a diff, without forwarding other footer text. Existing omitted-dialog reporting stays unchanged.

[Global Browser permissions](../../implemented/feature/2026-09-11-global-browser-permissions.md), [permissions in chat](../../implemented/feature/2026-09-07-browser-permissions-in-chat.md), [desktop Browser settings](../../implemented/feature/2026-08-26-desktop-browser-settings.md) and [controlled tabs](../../implemented/feature/2026-08-22-active-controlled-browser-tabs.md) remain active owners of their existing rules. This backend adapter does not supersede those notes or change defaults, model tools, CDP access or manual-download policy.

## Alternatives considered

**Reuse the user's native download confirmation.** It does not identify the owning Agent or its open turn and cannot substitute for the Host's Downloads approval.

**Treat Browsing permission as Downloads permission.** A page click or navigation can trigger an asynchronous file response. Its file permission must be decided independently at DownloadStarting.

**Accept a model-provided destination or raw DevTools command.** Neither is needed; the existing native staged path already resolves the approved user destination.

## Acceptance criteria

Run the private permission-state tests, including consumed, repeated, refused, revoked and wrong-connection receipts. Run the assembled Host/child permission tests with live controlEnabled propagation. A native loopback-only fixture must prove Ask allow and deny, Block independently of Browsing, Allow, exact background tab targeting while a personal tab is selected, document/origin replacement, takeover during approval and transfer, disconnect and control/policy changes before publication. It must compare exact file bytes, receipt outcomes, duplicate-file preservation and temporary-file cleanup, and replay existing manual downloads unchanged. Keep this proposed until native compilation and that runtime evidence exist.

## Risks

WebView2 can begin or complete a download after the tool call returns. The connection and document checks must still hold when the user answers and when the temporary file is published. Approval timeouts, missing ownership and interrupted transfers can leave a download pending or require temporary-file cleanup.

Native protocol waits pump the main thread while `with_tabs` temporarily removes the window's tab inventory. Posting a download decision to that thread alone does not make its ownership lookup safe: the posted callback can run inside the wait and mistake the borrowed inventory for a closed owner. Download decisions also use the existing in-flight window queue, retaining the WebView2 deferral until the inventory is restored. The queued decision then applies every captured connection, document, revision, origin and policy check; a busy inventory never grants authority. This ordering needs native red/green verification with the hidden runner before integrated acceptance is claimed.

## Source checkpoint

The dedicated [Agent download runner](../../../../apps/desktop-rust/tests/browser-native-agent-download-smoke.mjs) drives a built Host and native executable against synthetic loopback pages. It holds the model turn open while the owning chat handles the download. Thirteen cases cover Allow, Ask, rejection, Block, background targeting, duplicate preservation, document replacement, takeover, control and policy changes, and turn cancellation. The five native permission-state tests and focused Host service and settings tests passed. Acceptance in the integrated WebView2 window remains pending. The runner supports `--hidden` and retains all thirteen cases. A missing first approval reports the issued model step, actual file-request signal, last tool result and bounded native state instead of treating every timeout as a permission-service failure. The hidden path uses the existing invisible-window assertions and disposable shell and Browser directories; it needs no native-dialog answer helper.

Cancellation cases wait until the click has returned and the fixture server holds the next model response before invoking `session.cancel`. The server verifies that barrier before the action and requires the aborted client to close its held response before scenario completion. This prevents an active click's abort listener from substituting for cancellation of a detached download. Failures report the barrier and transport state plus only durable turn and approval events from the disposable session log. The RPC's `accepted: true` confirms admission; withdrawn questions, cancelled receipts, exact files and transport closure remain independent completion requirements.

## Observation verification

The dependency-free observation tests pass five cases for bounded text, document isolation, latest-attempt ordering, publication and dialog composition. A headless fixture using the production permission state passes sixteen tests including exact connection replacement, competing ownership, tab/document isolation, policy revocation and closure. Run its integrated target with `cargo test --locked --manifest-path apps/desktop-rust/Cargo.toml --features desktop --test browser-download-observation-state`; it opens no window. The tool-browser suite passes 69 tests, including exact-outcome selection in omitted, compact and diff output and rejection of other footer text. The selective keyless Browser example pins the denial in logged tool results through the real Loader, Browser service and formatter. Native compilation and model-visible WebView2 acceptance remain unverified for this observation change. The next native fixture must read Browser state after Ask denial, Block and transfer cancellation, check the exact fixed footer and absence of file details, then verify another tab, replacement document and replacement connection cannot read it.
