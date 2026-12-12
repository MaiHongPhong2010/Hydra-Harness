# Browser device information

The browser plugin exposes `ctx.deviceInfo.getClientInfo()` synchronously before or after Host login. Each call reads the current page's User-Agent and browser features. A supplied field has an `evidence` entry. An absent field has a `missing` reason of `unsupported` outside a browser or `unavailable` when browser signals cannot identify it.

The returned descriptions include operating-system family, browser name and version, operating-system version, device class and a disclosed model code. Reduced User-Agent placeholders are omitted. iPad browser features can refine a desktop Mac User-Agent into an iOS tablet description.

Consumers choose when to read, store or transmit the result. The service contributes no model input or tools and is removed when its Cordis plugin is disposed.

## Model Experience

### Device descriptions

#### What the model sees

`ctx.deviceInfo.getClientInfo()` returns descriptions to its caller. A consumer owns any use in model requests.

#### Token effect

Collection adds no model tokens.

#### KV Cache effect

Collection leaves request prefixes and cache keys unchanged.

## Known Limitations and Deferred Work

- Browser signals can be reduced or spoofed and cannot establish authenticated identity. Authentication, device association and persistence belong to consuming plugins.
- Exact hardware models and OS versions are available only when the browser discloses them.

[DeepSeek reference](https://github.com/deepseek-ai/deepseek-harness/tree/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/client/ui-device-info)
