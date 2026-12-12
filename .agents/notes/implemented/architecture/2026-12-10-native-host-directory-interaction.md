# Agent Note: Native Host directory interaction and boot selection

Status: implemented

Date: 2026-12-10

## Problem

The Rust Host needs the existing local and remote workspace-directory interactions without a Node provider process. A staged client graph contains one directory-flow occupant, while the suitable interaction depends on the deployed Host. Shipping both clients must not mount both into the same single-occupant slots. Native dialogs and filesystem operations also need an owner that survives request cancellation until their resources settle.

## Decision

Implement the [directory-picker capability](../../implemented/architecture/2026-07-28-directory-picker-capability-seam.md) in the [native Host actions owner](../../../../apps/desktop-rust/src/rust_host_host_actions.rs). `host.pickDirectory` returns one chosen path or null for operator cancellation. `host.listDirectory` returns the requested level, account home, breadcrumbs, sorted child-directory rows, dot-hidden flags and truncation. Symlinks to directories remain eligible. `host.createDirectory` creates one nonblank child segment under an existing absolute parent and distinguishes existing children from creation failure. Browse paths must be fully qualified and are normalized without changing lexical ancestry through symlink resolution. The inactive interaction returns `directory-picker-unavailable`.

Directory browsing uses the Host account's filesystem privileges across the full filesystem, independently of the model's workspace sandbox. Workspace adoption remains the existing separate operation. Keep the Host's authority and Origin checks on the public RPC carrier; binding and access controls determine who can exercise these operator actions. Native picker and opener calls additionally require loopback access with same-origin browser metadata, matching the native private-control policy. `host.openPath` validates an existing filesystem target and hands it to the platform opener, independently of the selected picker interaction. `host.describe.canOpenPath` reports the boot-time opener capability.

Resolve the private validated `host-actions` settings once at boot: `kind` is `auto`, `native` or `browse`, and `maxEntries` defaults to 1000. Preserve the [adaptive-default decision](../../implemented/feature/2026-07-29-directory-picker-adaptive-default.md): Windows and macOS use native for a `127.0.0.1` bind without SSH markers; Linux additionally needs a display and an executable Zenity or KDialog, and the Desktop WSL route uses browse. Other contexts select browse. Auto does not detect unattended Windows sessions; deployments can pin browse explicitly. Selection stays fixed until restart; native failures do not switch kinds during a request.

Retain each admitted operation in the Host owner. Dropping its caller signals cancellation; shutdown closes admission, cancels retained work and joins it. Listing checks cancellation between filesystem operations. Blocking filesystem work remains awaited, including a creation whose side effect has already occurred. A modal picker has no ordinary RPC deadline. On Windows, launch the same Rust executable's internal COM directory-picker child with a dedicated parent pipe. Closing that pipe closes only windows on the child's dialog thread; the parent awaits child exit and enforces bounded termination when necessary. This preserves crash isolation and avoids closing another picker. Platform opener handoffs and native subprocess output remain owned and bounded.

The [stager](../../../../apps/desktop-rust/stage-rust-host-web.mjs) reads both canonical picker packages' normal-built `lib/client.js` products, validates their package identity and client export, and matches the mounted Host bundle's revision and bytes. It leaves the boot graph unchanged and writes both bundles plus `web-dist/native-surfaces.json`: version 1 contains `directoryPicker.native` and `.browse`, each with exact canonical `id`, twelve-hex content `rev` and revision-qualified local `url`. The [packer](../../../../apps/desktop-rust/package-native.mjs) validates the bounded 16 KiB metadata and both bundle hashes. Generic frontends without a picker need no metadata.

At boot, the [native selector](../../../../apps/desktop-rust/src/rust_host_native_surfaces.rs) validates that metadata and both regular bundle files before replacing exactly one existing picker entry's identity, revision and URL with the selected alternative. Other entries, their order and surrounding document data remain intact; serialized JSON is script-safe. Missing, malformed, duplicate, orphaned or inconsistent metadata fails startup. Hashes provide consistency with the packaged bytes, not authenticity against an attacker who can replace the installation. Node remains a build-time assembly tool; picker selection, RPCs and dialogs require no Node runtime. The [installation layout](../../implemented/architecture/2026-12-10-native-installation-layout.md) and [build validation](../../implemented/process/2026-12-10-native-package-build-and-validation.md) retain package publication ownership.

The canonical capability, adaptive-default and [native-picker interaction](../../implemented/feature/2026-07-27-native-workspace-directory-picker.md) notes remain active for their domain and UI requirements. The [Windows fallback decision](../../implemented/simplification/2026-08-04-drop-windows-powershell-picker-fallback.md) retains the rule that native implementation failures surface directly rather than triggering a legacy picker or cross-kind fallback. This decision owns their native execution, cancellation and packaged boot selection.

## Alternatives considered

**Mount both picker clients and branch in the UI.** The canonical directory-flow slots accept one occupant. Double mounting violates composition and duplicates backend selection in client code.

**Retain a Node picker provider at runtime.** It preserves a runtime dependency and introduces another process owner for filesystem access, cancellation and shutdown.

**Choose a different interaction after a native failure.** The boot-selected client and Host capability must agree. A request-time cross-kind fallback breaks that relationship and hides the original failure.

**Ship only the build machine's selected client.** Its attended display and bind context do not describe the installed deployment. Both pinned products are required for boot-time selection without rebuilding.

## Consequences

Windows listings use operating-system NLS collation, which can differ from Node's bundled ICU; non-Windows listings use stable Unicode ordering. Exact cross-runtime name-order parity is not established. Native JSON cannot preserve lone UTF-16 surrogates, and lossy OS-name conversion can merge otherwise distinct display names. Hidden flags follow dot naming rather than Windows hidden attributes.

Blocking filesystem calls can delay cancellation until the OS returns. Automatic selection cannot prove where the operator is; forwarded ports and detached sessions retain the canonical detection limitations. Positive Windows chooser and associated-application interactions, other-platform support, production-profile migration, final shortcut behavior and startup performance require separate acceptance.

## Verification

All 94 Host unit tests and all 284 executable integration tests pass on the Windows release build. Actual RPC fixtures cover unrestricted browse/create, directory links, sorted bounds and exact EOF, inactive-kind errors, malformed paths and privileged-request refusal. Unit tests cover already-cancelled native admission and awaited owner shutdown. The recorded Host transcript replays from actual output.

Twenty-five packaging, orchestration and staging cases pass, including actual normal-built picker products and bounded metadata, oversized bundles with valid revisions, private-payload refusal and failure cleanup. The normal built CLI packages forty-seven client bundles. Its archive is extracted before the shared Desktop, Headless, SDK, ACP, Web and Windows Agent-cookie checks; those checks pass with no Node process in the app tree. Backend-matched interactive directory adoption and supported-platform GUI behavior retain their own acceptance.
