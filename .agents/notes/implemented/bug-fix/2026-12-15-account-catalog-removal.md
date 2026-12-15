# Agent Note: Remove and restore a built-in account catalog

Status: implemented

## Problem

The native DeepSeek Account catalog owns an entire settings namespace and supplies its models through discovery. Clearing its user settings restores the built-in defaults. A signed-out catalog therefore appeared in Models without a way to remove it.

## Decision

The account catalog accepts a boolean `enabled` setting, defaulting to true for existing profiles. [Models](../../../../packages/client/ui-settings-models/README.md#accounts) recognizes the resolved switch on a whole-namespace account route. Delete and Add provider change this field with the selected revision and merge the acknowledged namespace into the shared settings mirror. Accounts still owns authorization as described in the [ownership decision](../architecture/2026-10-11-accounts-models-settings-ownership.md).

## Alternatives considered

Hiding just the row would allow saved selections to continue using the provider. Unregistering the plugin would remove the sign-in and restoration paths.

## Consequences

The Host keeps an inactive directory entry while excluding the disabled catalog from discovery and inference. Existing chats retain their model history. A user can select another provider or restore the catalog to continue. Model overrides, account credentials and the API-key route are independent of this switch.

## Verification

The [component scenarios](../../../../packages/client/ui-settings-models/tests/components.client.spec.tsx) cover signed-out removal, failed writes, read-only settings and restoration. The [native scenario](../../../../apps/desktop/tests/fixtures/host-deepseek-account-removal.rs) covers persistence, discovery, credentials and model selection across restart.
