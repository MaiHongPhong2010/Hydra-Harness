# Browser runtime

The service runs controlled Browser operations for the owning agent. Rust Desktop uses its private connection to the native window. Standalone Web and Headless start separate Playwright Chromium contexts on first use. Install the matching headless browser with `npx playwright-core@1.61.1 install chromium --only-shell`.

The Browser service owns approval checks and the lifetime of each connection. The shared settings section reads the durable `browser-electron` namespace so saved Browser preferences still apply across the change of runtime.

On Windows Rust Desktop, `browser_history_search` searches the personal Browser ledger after both Browsing permission and the separate History policy allow it. History defaults to asking for approval of the exact query. Each result contains only a matching URL, title, and visit time, with at most 20 results. The service rechecks current policies after asynchronous preparation and before releasing results. Cancellation withholds the reply. The native connection verifies the requesting chat and window and rejects searches while its Agent tabs are under user control. Standalone Web and Headless do not expose this tool.

## Model Experience

Indirectly, through [Browser tools](../tool-browser/README.md) that expose the provider's available operations and render their results.

#### KV Cache effect

Tool schemas remain stable while the provider remains selected. Browser observations are appended to the conversation as tool results.

## Known Limitations and Deferred Work

- The default Browser provider supports the core actions. Diagnostic tools, file transfer, and PageAgent are outside this provider's tool set.
- Chromium profiles start with fresh cookies.
