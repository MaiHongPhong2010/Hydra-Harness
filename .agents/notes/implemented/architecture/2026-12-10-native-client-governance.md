# Agent Note: Native client capabilities and private controls

Status: implemented

Date: 2026-12-10

## Problem

Packaged browser plugins need matching Rust services, and private operator methods must enforce caller authority before parsing or effects.

## Decision

The [Host](../../../../apps/desktop-rust/src/bin/host.rs) classifies private methods centrally. They require a loopback Host and peer with supplied same-origin metadata. Session mutations also recheck child ownership and deletion/version reservations under the writer coordinator.

[Boot selection](../../../../apps/desktop-rust/src/rust_host_native_surfaces.rs) excludes the development HMR client because packaged artifacts have no rebuild channel. [Inspection](../../../../apps/desktop-rust/src/rust_host_inspection.rs) validates and replaces actual client manifests and reads session-owned definitions separately from installed native capabilities.

Preset list/read requests discard unknown fields as their canonical Zod schemas do. Only workspaceId selects the catalog; read validates its preset ID separately. A Settings target's layer field cannot grant authoring authority.

## Alternatives considered

**Project native inventory as Cordis definitions.** It invents session ownership. **Return success for missing execution.** It hides absent providers.

## Verification

The private-authority fixture rejects seventy-two calls without data changes or discovery traffic and retains valid local handlers. Real manifest/inventory and preset fixtures pass. The final extracted headless UI passes eight flows with zero unexpected RPC, console, page or HTTP failures and no runtime Node process. These checks do not establish native Desktop Files/Terminal selection or imported profile activation.

## Consequences

Private clients without Origin metadata are refused. Ten uncomposed Cordis execution methods return typed errors; full dynamic definition execution remains unfinished.
