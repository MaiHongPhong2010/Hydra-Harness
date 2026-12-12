# Browser Device Hub

The Web plugin opens one native Host admission and presence stream for its lifetime. It exposes `ctx.deviceHub.list()`, `requestLogout(deviceId)` and `signOut()` to browser consumers. `available` reports whether this connection has been admitted. Local HTTP uses a bearer credential kept in memory. Native HTTPS, including a Host on another machine, uses its signed same-origin browser cookie when admission returns a null token. Unsupported or revoked admissions stop this consumer until its plugin is mounted again.

After the first presence frame, the plugin reports the current [browser description](../ui-device-info/README.md) and the Host-advertised recognition evidence. The default browser-profile source stores one private UUID per origin in IndexedDB. A serialized transaction makes concurrent tabs use the same profile key. Browsers without available storage keep provisional presence. Presence reconnects reuse their admission credential and report browser details again.

The directory belongs to the Host. Recognition keys identify a browser profile, while each tab retains its own connection and credential. A completed logout revokes the issuer's target connections. Disposing the plugin aborts its requests and waits for its presence loop to stop.

## Model Experience

### Device directory

#### What the model sees

`ctx.deviceHub` is a browser service. It supplies no model messages or tools.

#### Token effect

The service adds zero model tokens.

#### KV Cache effect

Browser presence leaves model request prefixes unchanged.

## Known Limitations and Deferred Work

- Nonlocal HTTP pages and HTTPS pages without the native Host boot declaration leave this consumer inactive. Browsers with storage blocked retain provisional profile identities.

[DeepSeek Device Hub reference](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/host/device-hub/README.md)
