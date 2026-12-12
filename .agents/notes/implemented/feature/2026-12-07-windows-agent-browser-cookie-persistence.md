# Agent Note: Persist Windows Agent Browser site data

Status: implemented

## Problem

Users who sign in through an Agent tab need the site's persistent cookies when they reopen the same conversation. Browser connections and native windows can close while the conversation remains available.

## Decision

Windows Agent tabs use a regular WebView2 profile for the owning conversation. The directory name is a SHA-256 digest of the exact session ID. A fixed length and lowercase hexadecimal encoding keep case-sensitive IDs distinct on Windows and avoid interpreting IDs as paths. Closing the connection releases the views and leaves the conversation's website data available for a later connection.

The [native installation](../architecture/2026-12-10-native-installation-layout.md) passes the resolved data home explicitly to Browser. WebView2 profile arguments use compatible Win32 paths while filesystem ownership checks retain canonical paths. Simplification preserves the selected directory and its conversation hash; a verbatim local path can display pages without creating the persistent cookie store in the evaluated Windows runtime.

Imported random 32-character profile directories have no recoverable chat identity. Native Desktop lets the operator explicitly select one for the current chat. A versioned, atomically written ledger stores exclusive claims by the session digest; the default remains the deterministic conversation profile. Switching releases the old claim and closes that chat's Agent views and connections across its Desktop windows before committing the choice. Directory contents remain intact. Recovery refuses while a page operation owns native tabs, and the client discards recovery actions or responses after a chat change.

## Alternatives considered

**Keep private WebView2 or allocate a new directory on reconnect.** Neither approach carries persistent site cookies into the reopened conversation.

**Reuse the personal profile or share an Agent profile between conversations.** Either option gives an Agent tab access to sign-in state from outside its owning conversation.

**Infer legacy ownership from timestamps, directory order or visited sites.** These observations do not identify the original chat. Explicit operator selection can recover a saved login without asserting historical ownership.

## Consequences

WebView2 preserves site data under the conversation profile and applies each site's cookie expiry. The [native Agent smoke](../../../../apps/desktop-rust/tests/browser-native-agent-smoke.mjs) checks that the fixture cookie is available in the same conversation after restarting Desktop and absent from another conversation.
