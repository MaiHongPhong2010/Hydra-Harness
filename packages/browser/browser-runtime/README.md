# Browser runtime

The service runs controlled Browser operations for the owning agent. Rust Desktop uses its private connection to the native window. Standalone Web and Headless start separate Playwright Chromium contexts on first use. Install the matching headless browser with `npx playwright-core@1.61.1 install chromium --only-shell`.

The Browser service owns approval checks and the lifetime of each connection. The shared settings section reads the durable `browser-electron` namespace so saved Browser preferences still apply across the change of runtime.

On Windows Rust Desktop, `browser_history_search` searches the personal Browser ledger after both Browsing permission and the separate History policy allow it. History defaults to asking for approval of the exact query. Each result contains only a matching URL, title, and visit time, with at most 20 results. The service rechecks current policies after asynchronous preparation and before releasing results. Cancellation withholds the reply. The native connection verifies the requesting chat and window and rejects searches while its Agent tabs are under user control. Standalone Web and Headless do not expose this tool.

Windows Desktop selects an approved local file through an observed HTML file input, including a hidden chooser input. The Host resolves the file before requesting Uploads approval and binds the decision to the tab, document, origin and native control revision. Takeover invalidates a queued upload approval even after control returns. Desktop rechecks the input and file before selecting it. Use an absolute path readable by Windows. The file input's form still controls submission.

Windows Agent tabs support named page keys and modifier combinations, hit-tested hover, enabled dropdown options by label, text selection, and vertical or horizontal page and element scrolling. Keyboard and pointer events stay inside the assigned WebView2 tab. Wait tools capture that tab once and poll for settled state and optional text conditions, with cancellation and current policy checks between reads. A timed-out condition reports failure. These operations preserve the existing tab, document, site and takeover checks and do not expose script execution or raw CDP.

Windows Agent Back and Forward resolve the actual adjacent Chromium history entry before Browsing approval. Approval identifies its destination and tab. The native operation rejects a changed source document, source entry or destination, checks the destination's current site rule and confirms the resulting committed entry. An unavailable previous or next entry reports failure. The Agent's logical target and the user's personal-tab selection are retained.

Windows native CDP diagnostics default to disabled. The `nativeCdpDiagnostics` user setting and `allowFullCdpAccess` deployment ceiling enable approved `Page.getLayoutMetrics` and `Performance.getMetrics` reads with empty parameters. Each call requires Browsing permission and a fresh one-use approval for the exact tab and HTTP(S) origin. The Host and native window pin the document and control revision, recheck current permissions after asynchronous work and withhold a cancelled or replaced document's result. Takeover and a disabled diagnostics setting invalidate queued approval even after control or the setting is restored.

The same native opt-in enables lifecycle reads through `browser_cdp_read_events`. Each approved read queries the settled top document's current CDP milestones and returns up to two `Page.lifecycleEvent` entries with only `name`, positive monotonic `timestamp` and receipt time. The names are `DOMContentLoaded` and `load`, with sequences `2 * document + 1` and `2 * document + 2`. Reads accept a nonnegative safe-integer cursor and a limit from 1 to 100. An empty result keeps the requested cursor. Capture starts after approval and retains no background event stream. Results omit frame, loader and execution-context identifiers.

Windows `browser_find` reads visible text and labels in the assigned tab's top document without a trailing snapshot. Text/query matching ignores case; regex accepts a pattern or `/pattern/i`. Each call returns at most 20 short snippets with observed refs. Hidden content, scripts and form values are excluded. Searching is bounded to 5,000 elements and 100,000 text characters, with at most 4,096 characters per node and a one-second renderer execution limit. Truncated results require a narrower query. A ref expires on the next find, page DOM mutation, same-document URL change, navigation or tab closure. Hydra's transient pointer overlay does not expire refs. Refind after a stale-target rejection.

Windows `browser_console_messages` reads retained console lines from the assigned Agent tab after Browsing permission succeeds. The read filters by severity and returns the diagnostic without a page snapshot. Capture covers the top document's default execution context. Child frames and object properties stay out of the result. Navigation and user takeover discard retained lines, and capture pauses while the user controls the tab. The operation uses fixed WebView2 protocol methods.

Windows `browser_drag` uses two observed element indexes from the same document. It supports in-page pointer gestures and HTML drag data, rejects file payloads, and releases native pointer state after failures. Both targets must be visible and uncovered in one viewport.

Windows `browser_click_at` requires `agentCoordinateClicks: true` in the connection's first ready frame. It sends CSS viewport coordinates, a left, middle or right button and a click count from one through three to the assigned Agent tab. The native gesture retains its actual backend node and document, rechecks the hit before each pointer step, and rejects file inputs, file-picker labels and child-frame targets. Input uses the tab's virtual pointer and preserves the selected personal tab. A Host paired with an older native binary retains the tool schema and rejects its execution before sending a coordinate action.

Windows `browser_resize` requires `agentViewportResize: true` in the first ready frame. It changes only the assigned tab's CSS viewport, accepting integer dimensions from 1 through 8192. The native panel and personal tabs retain their dimensions. A failed resize restores the prior override; takeover clears it, and closing the tab destroys its controller. Returning control uses the natural panel viewport until another resize. Captures from this connection must include CSS coordinates so bounded PNG evidence remains usable for pointer input. Older native connections retain the schema and reject execution before resize dispatch.

Native `browser_drop` requires `agentDrops: true` in the active connection's ready capabilities. It accepts up to 32 readable local files and one `text/plain` value of at most 65,536 UTF-8 bytes, including mixed drops. The Host captures the observed target's tab, document, origin, control revision and backend node before asking for each canonical file's Uploads approval. Text-only drops use Browsing permission after target resolution. The Host rechecks the exact target after approval and sends the captured values through the fixed drop operation. Electron retains its existing MIME and file-drop protocol.

Windows state and snapshot reads keep their observed numeric DOM indexes and add read-only Chromium accessibility context from the top document. One fixed Accessibility read is limited to depth six and a 1 MiB response before JSON parsing. The projection considers at most 2,000 nodes and emits at most 80 lines within roughly 4 KiB, including headings, controls and allowed states. Ignored or hidden nodes, child frames and AX values are omitted. The AX region has no action refs; use the indexed controls or `browser_find` to act. Loading, unavailable and truncated reads are labeled. Navigation, URL changes or takeover during the read cancel the snapshot. Structured reads skip the unstructured body-text dump.

Windows Agent downloads use the owning conversation's Downloads approval and native save path. Approval applies to the current policy, connection, tab, document and origin. Browser state reports the latest denied or cancelled attempt only to its owning connection, tab and document, without file details. The [connection-bound download proposal](../../../.agents/notes/proposed/architecture/2026-12-05-windows-agent-download-permissions.md) records the pending native acceptance.

Windows `browser_handle_dialog` accepts or dismisses the assigned tab's current JavaScript alert, confirm or prompt. Prompt text is limited to 4096 bytes. Pending dialogs appear in metadata-only and full observations and mark the page unsettled. Other page actions are rejected until the dialog is answered or dismissed by navigation, takeover or cleanup. The existing Browsing permission and ownership checks also apply to dialog decisions.

Desktop cancellation identifies the active native call by its private connection and request id. Takeover or cancellation during a native protocol wait withdraws that call's authority before another input step. Deferred Browser controls refresh from the restored tab inventory, while late replies and cancellation cannot authorize a replacement call.

## Model Experience

Indirectly, through [Browser tools](../tool-browser/README.md) that expose the provider's available operations and render their results.

#### KV Cache effect

Tool schemas remain stable while the provider remains selected. Browser observations are appended to the conversation as tool results.

## Known Limitations and Deferred Work

- Standalone Web and Headless support the core Browser actions. Their diagnostic, file transfer, and PageAgent operations remain pending.
- Chromium profiles start with fresh cookies.
