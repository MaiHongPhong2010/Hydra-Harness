# Agent Note: Shared Hydra home

Status: implemented

## Problem

A nested default profile split settings, plugin data, chats and Browser state between two directories. An existing installation can contain different versions of the same files in both locations.

## Decision

The [installation resolver](../../../../apps/desktop/src/native_installation.rs) defaults to `~/.hydra` and retains absolute `HYDRA_HOME` overrides. Desktop stores the shell WebView, Browser and environment preferences under `desktop` within that home. The [profile reader](../../../../apps/desktop/src/host_profile_inspect.rs) inventories the same Browser location. The [writer checks](../../../../apps/desktop/src/host_profile_format.rs) still require ownership of existing chat data.

Consolidation is an [offline operation](../../../../apps/desktop/README.md#native-package-evaluation). Keep recoverable copies of both profiles, compare overlapping files and preserve the active Browser databases together. The [session store](../../../../apps/desktop/src/host_session_log.rs) derives the project directory from the header's working directory. The [workspace registry](../../../../apps/desktop/src/host_workspace.rs) filters sessions by that same directory. A relocated task therefore needs consistent session headers, project directories, workspace entries and review metadata. Preserve event records byte for byte.

## Alternatives considered

Merging directories on each launch could replace a newer credential, overwrite a session or combine files from different database checkpoints. A directory link would leave two names for the same profile and complicate writer coordination.

## Consequences

Existing installations with nested data need a separate transfer before using this default. Rollback requires the earlier application and the corresponding pre-transfer data. No automatic import or credential conversion runs at startup.

## Verification

The [installed application tests](../../../../apps/desktop/tests/fixtures/native-installation.rs) cover the default directory, explicit overrides and refusal to write to an unowned profile. The [Windows Browser check](../../../../apps/desktop/tests/browser-native-agent-smoke.mjs) exercises restart persistence and conversation isolation under the new directory.
