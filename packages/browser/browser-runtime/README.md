# Browser runtime

The service runs controlled Browser operations for the owning agent. Rust Desktop uses its private connection to the native window. Standalone Web and Headless start separate Playwright Chromium contexts on first use. Install the matching headless browser with `npx playwright-core@1.61.1 install chromium --only-shell`.

The Browser service owns approval checks and the lifetime of each connection. The shared settings section reads the durable `browser-electron` namespace so saved Browser preferences still apply across the change of runtime.

The Windows CEF preview uses this service's managed native transport and captured PageAgent model callbacks. Permissions, assigned-tab checks, action queues, cancellation, and connection framing have one implementation. Standalone Chromium and the regular Rust Desktop advertise core tools. CEF exposes its additional capabilities only under their explicit settings and permissions.

Closing a connection stops admission of model requests and permission questions. Duplicate active PageAgent call IDs retain their original cancellation owner and do not start another model request. Non-object protocol frames are ignored.

## Security

The Host checks settings, origin policy, approval and assigned-tab ownership before native dispatch. Taking over a native tab revokes pending agent authority. Native profiles may hold signed-in website sessions, so page content must remain untrusted even on approved origins. Autofill passwords remain inside native storage. The UI receives login metadata. Standalone Chromium blocks Host addresses, popups, service workers and ordinary tool access to file or password inputs.

## Model Experience

Indirectly, through [Browser tools](../tool-browser/README.md) that expose the provider's available operations and render their results.

#### KV Cache effect

Tool schemas remain stable while the provider remains selected. Browser observations are appended to the conversation as tool results.

## Known Limitations and Deferred Work

- Standalone Chromium and regular Rust Desktop support the core actions. File transfer, diagnostic tools and PageAgent require the CEF preview.
- Standalone Chromium contexts start with fresh cookies.
