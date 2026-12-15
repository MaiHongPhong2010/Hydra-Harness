# Agent Note: OpenAI/Codex marketplace ownership

Status: implemented

## Problem

The native Hydra marketplace modeled npm packages and invoked `hydra plugin`, while imported plugins used OpenAI/Codex bundles. Maintaining both marketplace models made a source ambiguous and forced plugin authors to support an unused Hydra package format.

## Decision

`pluginInventory` validates and persists imported bundle sources. The [Claude and Codex marketplace decision](../architecture/2026-12-15-claude-codex-marketplaces.md) covers accepted catalogs and the lifecycle of their installed entries. Marketplace installation does not invoke `hydra plugin`.

The imported-plugin runtime remains the only marketplace-entry importer. It stages the selected OpenAI/Codex bundle, validates `.codex-plugin/plugin.json`, and keeps source-qualified lifecycle, MCP approval, and hook trust. The Settings ownership split is recorded in [Plugin source and capability separation](../feature/2026-09-02-plugin-source-and-capability-separation.md). Chat `/plugin marketplace` verbs persist those same sources and are recorded in [`/plugin marketplace` and `/plugin install` slash verbs](../feature/2026-09-04-plugin-marketplace-slash-verbs.md).

## Alternatives considered

**Keep the Hydra marketplace beside the OpenAI/Codex importer.** Rejected because the two catalogs install incompatible formats and create a second plugin-management path without a current owner.

**Translate OpenAI/Codex catalog entries into Hydra packages.** Rejected because a bundle imports directly and translation would recreate the unsupported Hydra package contract.

## Consequences

Existing Hydra runtime bundles remain part of the application composition. Settings imports compatible plugin bundles and leaves npm package installation to the CLI. Focused Host and client tests verify source validation, source removal, direct bundle import and the separate capability tabs.
