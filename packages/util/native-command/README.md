# @hydraharness/harness-native-command

A **zero-dependency no-shell `execFile` runner** shared by host-native OS integrations: one `runNativeCommand(command, args, signal)` call spawns the executable directly (never a shell string), captures utf8 stdout/stderr, propagates the caller's abort into child termination, and hides the transient console window on Windows. Failures reject with the exit `code` and both captured streams attached, so callers classify (missing tool, cancelled, real failure) without re-running anything.

Its two consumers are the host-side native integrations: the [`directory-picker-native`](../../host/directory-picker-native/README.md) backend's OS chooser commands and the gateway's open-with-default-application hand-off ([`@hydraharness/harness-host-apiproxy`](../../host/apiproxy/README.md) `host.openPath`). The `NativeCommandRunner` type is their injectable command boundary.

It is a **library, not a service or plugin**: no `ctx`, registers nothing, holds no state, emits no events.

## Surface

```ts
import { runNativeCommand, type NativeCommandRunner } from '@hydraharness/harness-native-command'
```

## Model Experience

None, as this is host-side subprocess plumbing; nothing here reaches a model request.

#### KV Cache effect

None; this package neither assembles nor sends a provider request.

## Known Limitations and Deferred Work

- **No output bounding** — both streams buffer unbounded in memory; every current caller invokes small native tools whose output is a path or an error line. Adopt `@hydraharness/harness-output-retention` bounding before pointing this at commands with meaningful output volume.

The desktop-bridge export routes directory selection and native open operations to an owning Electron parent. Native utility processes use parentPort; WSL uses token-authenticated frames over the child process pipes. Only allowlisted operations are accepted; cancellation removes the request listener and settles the caller.

The Rust Desktop shell also accepts private Autofill protection, contact-confirmation, Browser annotation screenshot, download-reveal and volume-root resolution requests from its local Host. Volume resolution uses its own request/result names, so its Windows result stays local while generic Host results retain WSL path translation. The WSL relay forwards only the public Host operations.
