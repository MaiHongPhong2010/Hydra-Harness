# Browser runtime

The service runs controlled Browser operations for the owning agent. Rust Desktop uses its private connection to the native window. Standalone Web and Headless start separate Playwright Chromium contexts on first use. Install the matching headless browser with `npx playwright-core@1.61.1 install chromium --only-shell`.

The Browser service owns approval checks and the lifetime of each connection. The shared settings section reads the durable `browser-electron` namespace so saved Browser preferences still apply across the change of runtime.

The Electron reference provider extends this service and supplies its process launcher and explicit PageAgent model callbacks. Permissions, assigned-tab checks, action queues, cancellation, and connection framing have one implementation. The default provider advertises core tools and keeps experimental JavaScript and full CDP unavailable even when those settings are enabled.

## Model Experience

Closing a connection stops admission of model requests and permission questions. Duplicate active PageAgent call IDs retain their original cancellation owner and do not start another model request. Non-object protocol frames are ignored.

Indirectly, through [Browser tools](../tool-browser/README.md) that expose the provider's available operations and render their results.

#### KV Cache effect

Tool schemas remain stable while the provider remains selected. Browser observations are appended to the conversation as tool results.

## Known Limitations and Deferred Work

- The default Browser provider supports the core actions. Diagnostic tools, file transfer, and PageAgent are outside this provider's tool set.
- Chromium profiles start with fresh cookies.
