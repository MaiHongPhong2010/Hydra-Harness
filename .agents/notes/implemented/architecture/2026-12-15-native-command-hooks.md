# Agent Note: Native command hook execution and review

Status: implemented

## Problem

The [marketplace importer](2026-12-15-claude-codex-marketplaces.md) needs to keep a plugin's non-executable content available during hook review. Saving a source or activating a plugin alone must never authorize its commands. A queued turn may outlive a settings edit, revocation or package upgrade.

## Decision

The [profile registry](../../../../apps/desktop/src/host_user_hooks.rs) and [imported hook reader](../../../../apps/desktop/src/host_imported_hooks.rs) use the [same parser and managed process runner](../../../../apps/desktop/src/host_hooks.rs). The local client presents the source, installed folder, hook declarations and definition digest. It checks for changes when the user confirms and supplies the reviewed version and digest to the Host. The Rust Host compares both while holding the registry lock. The Node Host compares them inside its mutation queue. Direct callers can still trust the current definitions by identity.

The [native dispatcher](../../../../apps/desktop/src/host_chat_hooks.rs) takes a per-turn snapshot and rechecks the selected record or trusted revision before each launch. It runs commands outside the session disk lock. A new native package version clears the grant even for unchanged hook JSON, since a referenced script may have changed. User commands follow the current contents of their explicitly configured JSON file. Only the local profile can register commands.

The dispatcher records invocation and outcome in the session log. A prompt awaiting a hook decision is consumed from the inbox before it enters model history. Denied prompts never become model messages. Accepted context uses a plugin source. Tool denials and post-execution feedback use the ordinary result path, including Code Mode. Stop feedback can extend a turn once.

## Alternatives considered

Granting trust on installation would also authorize commands when a user only wanted skills. Checking the displayed version in the browser alone leaves a race with a concurrent install. Running hooks while holding the session lock delays cancellation and blocks unrelated sessions.

## Consequences

Hook commands have the Host user's permissions. The [Desktop instructions](../../../../apps/desktop/README.md#command-hooks) describe supported events and limits. The [native HTTP tests](../../../../apps/desktop/tests/fixtures/host-hooks.rs) exercise persistence and model requests with a loopback provider. The [browser replay](../../../../apps/web/tests/plugin-marketplaces.e2e.ts) covers cancellation, explicit trust and revocation.
