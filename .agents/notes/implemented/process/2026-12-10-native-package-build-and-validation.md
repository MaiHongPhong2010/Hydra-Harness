# Agent Note: Native package build and validation

Status: implemented

## Problem

A native package needs the assembled client plugin graph as well as the Web shell. Source aliases and incomplete client outputs can hide TypeScript failures or load a different module instance from the installed application. Packaging also needs to keep the Node assembly process and its temporary profile outside the native runtime and published files.

## Decision

The normal root build produces Host libraries, typed client libraries, browser bundles and the Vite shell with one selected public build environment. Its [client artifact record](../../../../scripts/client-build-environment.ts) binds the resulting files to that environment. Native packaging consumes these normal products; source-resolution hooks and mutable runtime test hooks are not part of the build procedure.

Before starting the assembly Host, the orchestrator runs `node apps/desktop-rust/build-rust-host-web-formatter.mjs --check`. The [formatter manifest](../../../../apps/desktop-rust/src/rust_host_web_formatter.manifest.json) binds the generated JavaScript resource and license notices to 65 hashed source and dependency inputs. Stale generated resources reject packaging. This check uses Node at build time; the Rust Host embeds the formatter resource.

The [native build orchestrator](../../../../apps/desktop-rust/build-native-package.mjs) starts the built CLI on IPv4 loopback in an empty private profile and working directory. Its environment contains platform essentials, isolated home directories, disabled telemetry and noninteractive mode. Inherited provider credentials and Node flags are absent. The [staging helper](../../../../apps/desktop-rust/stage-rust-host-web.mjs) checks shell asset agreement and client revisions before writing the assembled frontend. Closing the dedicated input pipe requests normal Host disposal; the orchestrator waits for a successful exit before calling the [native packer](../../../../apps/desktop-rust/package-native.mjs). Failure and cancellation reap owned processes and remove only the owned temporary build directory. The output directory must be absent.

Directory interaction staging includes both normal-built picker clients while retaining one mounted entry. The [native directory decision](../architecture/2026-12-10-native-host-directory-interaction.md) owns alternative-product identity, bounded metadata, integrity checks and boot-time selection. Private personalization documents and memory files are excluded from the frontend payload alongside other profile data.

The [Desktop workflow](../../../../.github/workflows/desktop-rust.yml) uses the official root build and one `desktop,rust-host` Cargo feature set for both binaries. It retains the legacy shell archive and its regression checks as rollback evidence. A separate native archive contains the paired binaries, assembled assets and [installation descriptor](../architecture/2026-12-10-native-installation-layout.md). Checks run against the extracted native archive, rather than the source binaries or an unpacked build directory. Both artifact families retain evaluation labels while migration acceptance remains open.

## Alternatives considered

Starting Node from the distributed app would preserve the runtime dependency. Assembling from source-resolved packages could bypass errors in emitted client inputs. Copying the CLI installation into the native archive would admit unnecessary runtime and private profile files. Replacing the legacy archive before the migration checks pass would remove a useful comparison and rollback path. Testing only unarchived binaries would miss lost frontend files or executable permissions during publication.

## Consequences

Node and pnpm remain build tools. The packaged runtime selects Rust directly and does not need either tool installed. A native package can be relocated with its descriptor and frontend. The assembly deadline covers readiness and staging; the separate packer owns file copying and atomic publication. A hanging or unsuccessfully disposed build Host cannot publish a package. The temporary build uses no production profile or provider key.

Windows release Desktop builds use the GUI PE subsystem. Explorer allocates a console for a console-subsystem entry point before child-process launch flags apply; hiding the paired Host alone does not prevent that window. The Host retains its console subsystem for CLI and SDK pipes and is launched without a console window by Desktop. The relocated-package fixture checks both PE subsystem values and the explicit stdout/stderr smoke transcript.

Local workflow checks establish command ordering and artifact separation; they do not establish that the hosted platform matrix passes. Evaluation artifacts do not authorize profile migration, shortcut cutover or a production release. The [Desktop acceptance checks](../../../../apps/desktop-rust/PARITY.md) and the full Host migration retain their own runtime, compatibility and performance requirements.

## Verification

The [orchestrator tests](../../../../apps/desktop-rust/tests/build-native-package.test.mjs) exercise a real HTTP assembly child, environment isolation, failed readiness and staging, cancellation, shutdown before publication, linked inputs, overwrite refusal and cleanup. Normal client compilation checks the emitted inputs without source aliases. Focused client tests preserve current props, registry identities and unavailable-settings guards.

Recorded native transcripts use runtime reads from the manifest-relative snapshot directory, including the [MCP turn](../../../../apps/desktop-rust/tests/fixtures/rust-host-mcp.rs), [workspace-file](../../../../apps/desktop-rust/tests/fixtures/rust-host-workspace-files.rs), [Anthropic failure](../../../../apps/desktop-rust/tests/fixtures/rust-host-anthropic.rs), [imported command](../../../../apps/desktop-rust/tests/fixtures/rust-host-imported-content.rs), [Host directory](../../../../apps/desktop-rust/tests/fixtures/rust-host-host-actions.rs) and [personalization](../../../../apps/desktop-rust/tests/fixtures/rust-host-personalization.rs) fixtures. Recording actual output does not require recompiling and relinking the integration executable. Strict JSON parsing and complete expected-row comparisons remain required; runtime loading does not relax transcript assertions.

The [native release smoke](../../../../apps/desktop-rust/tests/native-release-smoke.mjs) runs a saved model configuration against a local provider with Node unavailable to the app. Its [keyless transcript](../../../../apps/desktop-rust/tests/snapshots/native-release.txt) covers Desktop readiness, Headless writes and refused outside writes, reopened Web history, SDK resumption and ACP responses. It re-reads file effects and committed results. The [Windows Agent smoke](../../../../apps/desktop-rust/tests/browser-native-agent-smoke.mjs) separately verifies Browser actions, cookie persistence and conversation isolation through the extracted package's default entry point.
