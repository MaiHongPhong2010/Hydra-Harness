# Native shared frames

This Client plugin provides `ctx.sharedTexture` when the native shell exposes `globalThis.hydraSharedTexture`. Consumers that need the service during startup declare `export const inject = ['sharedTexture']` so Cordis waits for the provider. An optional consumer can check `ctx.get('sharedTexture')` at the point of use. Other browser documents have no shared-frame service.

Call `onFrame(listener)` to receive borrowed `VideoFrame` leases and JSON metadata. The shell admits one listener. Each delivered lease must be released after its GPU reads finish. Unsubscribing or unloading this plugin stops future delivery. Already delivered leases remain the consumer's responsibility. A listener failure releases that frame and reports a warning.

The plugin accepts no configuration. The native shell owns transport, adapter selection, frame admission and synchronization. The Host Loader entry only mounts the Client package.

## Model Experience

### Shared frames

#### What the model sees

`ctx.sharedTexture.onFrame` delivers frames to browser plugins. It does not contribute messages or tools to model requests.

#### Token effect

Frame delivery adds no model tokens.

#### KV Cache effect

Frame delivery leaves model prefixes and cache keys unchanged.

## Known Limitations and Deferred Work

- Availability depends on the native shell and its graphics backend. The service does not emulate frame delivery in ordinary Web documents.
- Consumers must compile with DOM types and release each frame only after rendering completes.

[DeepSeek reference](https://github.com/deepseek-ai/deepseek-harness/tree/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/shared-texture/shared-texture)
