# @hydraharness/harness-client-ui-renderer

The browser Cordis plugin that owns the React rendering layer. [`@hydraharness/harness-client-web`](../web/README.md) renders a framework-free boot page and loads the complete client plugin roster; after every entry activates, it calls `ctx.uiRenderer.mount(container)`. This package provides that service, installs the slot renderer, hydrates the existing boot DOM, switches to the assembled application before the next paint, and returns the React root's unmount disposer.

The client entry also owns the React implementation of slot outlets, session providers, and observable-to-uSES binding. Business plugins pass bare observable sources through typed slot `hooks`; the renderer binds them at the outlet. The plugin activates after `slots`, `sessions`, and `layout`, projects the selected session title with the `HYDRA_CLIENT_TITLE` suffix (default `Hydra harness`), and performs the sole context-level `renderSlot('root')` call. React, React DOM, Cordis, ui-slots, and ui-primitives retain one browser identity through the web shell's static module table; this package arrives as a dynamic client bundle.

## Client resources

The renderer provides `ctx.resources` for [address-based browser data](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/client/resources/README.md). A client plugin extends `ResourceProtocolMap` in ui-slots and registers its provider through `ctx.effect`. The provider's `open(address, { signal })` yields the current Typert result followed by updates. The address uses `dsh-resource://<protocol>/…`, with path semantics and access checks owned by that protocol. Duplicate provider registration fails. Provider disposal aborts its active streams and returns their addresses to `none`.

A slot's `useResource(address)` reads `none`, `loading`, `live`, or `failed`. A failure carries the last successful value when one exists. `ctx.resources.source(address)` exposes the same snapshot and subscription outside React. `ctx.resources.pin(address, signal)` holds the stream open until the signal aborts, for example while an open tab's body is unmounted. The first holder opens the stream, and the last release aborts it and clears the stored value. The provider must honor the abort signal to stop pending work promptly.

## Model Experience

None, as the UI renderer only assembles browser UI and contributes no model-visible input.

#### KV Cache effect

None; this package neither assembles nor sends provider requests.

## Known Limitations and Deferred Work

- **The first application frame waits for every client entry** — the boot kernel hands over the mount point only after the loader roster settles. Per-region readiness remains deferred.
- **Slot rendering has no Suspense integration or per-entry lazy loading** — the complete plugin roster settles before the renderer mounts the root.
- **Resource observables retain their identity for the renderer lifetime.** Released addresses discard their values and streams. Their observable records remain available to a subsequent subscription.
