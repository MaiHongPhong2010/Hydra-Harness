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

Run the private permission-state tests, including consumed, repeated, refused, revoked and wrong-connection receipts. Run the assembled Host/child permission tests with live controlEnabled propagation. A native loopback-only fixture must prove Ask allow and deny, Block independently of Browsing, Allow, exact background tab targeting while a personal tab is selected, document/origin replacement, takeover during approval and transfer, disconnect and control/policy changes before publication. It must compare exact file bytes, receipt outcomes, duplicate-file preservation and temporary-file cleanup, and replay existing manual downloads unchanged. The hidden WebView2 fixture also verifies model-visible observation isolation.

## Risks

WebView2 can begin or complete a download after the tool call returns. The connection and document checks must still hold when the user answers and when the temporary file is published. Approval timeouts, missing ownership and interrupted transfers can leave a download pending or require temporary-file cleanup.

Native protocol waits pump the main thread while `with_tabs` temporarily removes the window's tab inventory. A posted download callback can run inside the wait and mistake the borrowed inventory for a closed owner. Download decisions use the existing in-flight window queue, retaining the WebView2 deferral until the inventory is restored. A borrowed inventory keeps the decision queued. The queued decision then applies every captured connection, document, revision, origin and policy check. The hidden native run reproduces the unavailable owner during the protocol wait and verifies the queued download with the restored inventory.

## Source checkpoint

The dedicated [Agent download runner](../../../../apps/desktop-rust/tests/browser-native-agent-download-smoke.mjs) drives a built Host and native executable against synthetic loopback pages. It holds the model turn open while the owning chat handles the download. Thirteen cases cover Allow, Ask, rejection, Block, background targeting, duplicate preservation, document replacement, takeover, control and policy changes, and turn cancellation. The five native permission-state tests and focused Host service and settings tests passed. All thirteen cases pass in the integrated WebView2 window with `--hidden`, using the built Host and native executable. A missing first approval reports the issued model step, actual file-request signal, last tool result and bounded native state. The hidden path uses the existing invisible-window assertions, disposable shell and Browser directories, and chat approval controls.

Cancellation cases wait until the click has returned and the fixture server holds the next model response before invoking `session.cancel`. The server verifies that barrier before the action and requires the aborted client to close its held response before scenario completion. This exercises cancellation of a download that has outlived its click. Failures report the barrier and transport state plus only durable turn and approval events from the disposable session log. The RPC's `accepted: true` confirms admission. Withdrawn questions, cancelled receipts, exact files and transport closure remain independent completion requirements.

## Observation verification

The dependency-free observation tests pass five cases for bounded text, document isolation, latest-attempt ordering, publication and dialog composition. A headless fixture using the production permission state passes sixteen tests including exact connection replacement, competing ownership, tab/document isolation, policy revocation and closure. Run its integrated target with `cargo test --locked --manifest-path apps/desktop-rust/Cargo.toml --features desktop --test browser-download-observation-state`; it opens no window. The tool-browser suite passes 69 tests, including exact-outcome selection in omitted, compact and diff output and rejection of other footer text. The selective keyless Browser example pins the denial in logged tool results through the real Loader, Browser service and formatter. The hidden WebView2 fixture delivers fourteen additional tool results covering Ask denial, Downloads Block and cancellation after a policy change during transfer. It checks the fixed notice in full, diff and metadata output and verifies the absence of file names, disk paths and transfer URLs. The original tab retains its notice in the background. Another tab, a replacement document in the original tab and a fresh Browser connection each return a result without the prior notice. The fixture matches every additional model tool result to the exact text stored in its durable session log.
