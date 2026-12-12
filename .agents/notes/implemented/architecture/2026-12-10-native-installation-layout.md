# Agent Note: Native installation layout

Status: implemented

## Problem

The Desktop shell can supervise the Rust Host explicitly, but a portable installation also needs an entry point that locates its own Host and assembled frontend without a Node launcher. Selecting native data independently in each entry point can split chat, plugin and Browser state or open the production profile unintentionally.

## Decision

A [native installation descriptor](../../../../apps/desktop-rust/src/native_installation.rs) beside the paired executables selects the Rust Host for bare Desktop launch. Version one names two distinct adjacent executable files and one frontend directory using confined relative paths. The loader bounds descriptor bytes and rejects unknown fields, malformed versions, escaping members and missing required files. A missing descriptor retains development launch behavior; a present invalid descriptor fails. Explicit legacy launch remains available for development and rollback.

Desktop, Web, Headless, ACP, JSON-RPC and native plugin management resolve the same dedicated data root: an explicit absolute `HYDRA_HOME`, or the user's `.hydra/native-host` directory. Desktop passes that resolved home to the Host, shell WebView and Browser owners. Windows Agent tabs retain their persistent per-conversation profiles. Selecting a directory does not authorize adopting existing chat data; the [native writer safeguards](2026-12-08-rust-host-startup-preview.md) still apply. Legacy profile inventory deliberately continues to inspect the legacy profile selected by its own options.

Filesystem checks retain canonical paths. Windows WebView2 receives compatible profile paths through `dunce::simplified`, including the final Agent directory. Verbatim local paths can render pages while preventing creation of the cookie database in the evaluated runtime. Simplification preserves the directory's identity and avoids changing cookie expiry, encryption or per-conversation isolation. The [Agent-cookie decision](../feature/2026-12-07-windows-agent-browser-cookie-persistence.md) owns those storage guarantees.

The [build-time packer](../../../../apps/desktop-rust/package-native.mjs) copies explicit matching Rust executables and an already assembled frontend into a new output directory. It verifies shell assets, the client boot graph and each client bundle revision. Browser JavaScript remains part of the [client loading mechanism](2026-07-23-client-plugin-loading-model.md); the package contains no Node runtime. Linked inputs, overlapping destinations, profile and credential filenames, Node executables, addons and dependency directories are refused. [Plugin bundle management](2026-12-09-native-plugin-bundle-lifecycle.md) retains its separate payload and cache ownership.

The package root contains the paired executables, `web-dist`, `hydra-native.json` and a `licenses` directory containing only `native-web-formatter.txt`. The packer copies that notice from the [formatter license resource](../../../../apps/desktop-rust/src/rust_host_web_formatter.licenses.txt), requiring an unlinked, nonempty regular file of at most 1 MiB and checking it for changes during copying. The notice preserves the embedded formatter's third-party attribution without admitting an arbitrary source directory. It travels with the native archive; descriptor version one continues to name only the executable pair and frontend.

The frontend carries both picker client products and their [boot-selection metadata](2026-12-10-native-host-directory-interaction.md). This deployment-specific selection stays inside `web-dist` and leaves the installation descriptor and package root unchanged.

The [normal build and archive validation](../process/2026-12-10-native-package-build-and-validation.md) owns built-CLI assembly, temporary process disposal, client artifact provenance and the parallel native/legacy CI artifacts. This layout remains independent of the build process and its temporary files.

## Alternatives considered

Starting the installed JavaScript CLI would preserve a runtime Node dependency. Baking build-machine paths into the executables would prevent relocation. Treating malformed installation metadata as an absent descriptor could unexpectedly start a different runtime. Automatically selecting the legacy production home would mix runtime evaluation with data migration and weaken rollback isolation.

## Consequences

Node is a build tool for assembling client assets and packaging, rather than a dependency of the packaged launch. A same-parent staging directory and exclusive publisher lock serialize cooperating packers. The destination must remain absent through publication; Node's directory rename does not supply a portable no-replace guarantee against unrelated concurrent creators. Interrupted packaging can leave its staging and lock for operator inspection. A successful package does not establish complete Host parity, authorize profile migration or update an installed shortcut. Platform release packaging and production cutover retain their own acceptance checks.

## Verification

Resolver unit tests cover relocation, invalid metadata, path confinement and explicit/default home selection. The [packer tests](../../../../apps/desktop-rust/tests/package-native.test.mjs) cover asset and license preservation, the exact root layout, refused private and Node payloads, publication failures and retry. The [packaged executable fixture](../../../../apps/desktop-rust/tests/fixtures/rust-native-installation.rs) exercises relocated native startup, shared profile routing and hard failures with Node unavailable. Windows Browser restart checks use the [native Agent fixture](../../../../apps/desktop-rust/tests/browser-native-agent-smoke.mjs).

The Windows package check launches with no `HYDRA_HOME` and an isolated user home. It verifies ordinary local-drive WebView2 paths, a persistent cookie record after the writer exits, the same conversation's request after restart, and absence of that cookie in another conversation. The process observer distinguishes its Node test driver from the four native Desktop/Host pairs and verifies that the app creates no Node process or surviving child. These checks establish the evaluated Windows configuration; other platform release and profile-migration checks remain separate.
