# Agent Note: Claude and Codex plugin marketplaces

Status: implemented

## Problem

The local Settings tab needs the same marketplace operations on both Hosts. A source can publish multiple catalogs, repeat plugin names across files or mix ordinary bundles with entries requiring a vendor-specific installer. Treating every entry as executable or rejecting the whole catalog prevents users from safely choosing a compatible bundle.

## Decision

The [Settings tab](../../../../packages/client/ui-settings-plugin-inventory/README.md) offers explicit shortcuts to the public repositories. It sends a source and an optional selector. The [Web importer](../../../../packages/host/plugin-runtime/README.md) and [Rust Host](../../../../apps/desktop/src/host_marketplace.rs) resolve entries from the catalog again at import. They merge the primary Codex, API Codex, Claude and root files in that order. The first entry owns a repeated name. Unsupported source kinds stay out of the picker. Listing validates descriptors, while installation validates the selected bundle.

The local-only RPCs use the existing marketplace settings and version-one imported-plugin registry. The [native Git transport](../../../../apps/desktop/src/host_marketplace_git.rs) reads catalog and bundle files from the same fetched revision. A nested repository receives its own checkout with the catalog's commit in preference to its ref. The [native importer](../../../../apps/desktop/src/host_imported_install.rs) stages a bounded copy through confined handles, validates it and records a digest before selecting the immutable revision. New imports and newly discovered MCP servers start disabled. Catalog commands never run.

## Alternatives considered

Persisting the suggested catalogs automatically adds network traffic before the user chooses a source. Importing a browser-supplied checkout path loses the relationship between the selected entry and the catalog. Translating entries to npm packages would duplicate the [imported-plugin lifecycle](../simplification/2026-09-02-openai-codex-marketplace-ownership.md).

## Consequences

Marketplace switches affect installed entries owned by that source. Native removal withdraws records and retains private data and cached files so active readers can finish. Registry and settings writes are separate atomic file replacements. Remote sources on the Rust Host require Git and HTTPS. Catalog presence does not establish publisher identity or runtime compatibility. Vendor-specific components and imported shell hooks remain subject to [native limitations](../../../../apps/desktop/README.md).

The [native HTTP fixture](../../../../apps/desktop/tests/fixtures/host-marketplaces.rs) covers persistence, disabled installation, unavailable sources and removal. The [browser replay](../../../../apps/web/tests/plugin-marketplaces.e2e.ts) covers source shortcuts, catalog selection and plugin lifecycle without network access.
