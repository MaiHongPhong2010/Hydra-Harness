# Agent Note: Extend Session-scoped workspace resources with bounded content reads

Status: implemented

## Problem

The native [workspace resource provider](2026-12-11-native-addressed-browser-resources.md) supplies freshness and file availability. The [DeepSeek Workspace Files service](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/api/workspace-files/README.md) also supplies paged text, binary windows, related-file lookup, directory observation and ignore-aware search to Web readers.

## Decision

Use the same Session and loopback authority for metadata and content reads. Resolve the Session once at request admission and hold its profile lease while admitted filesystem work completes. A read owns one regular file handle, versions the handle before and after reading, and stops at its content bound. The byte response separates range metadata from its raw attachment bytes. The Deliverables renderer treats preview bytes as text and holds the same file resource while the preview is open.

Follow a directory by sampling its identity and direct children. Directory entries share the native workspace's confined path authority. Search runs a configured Host ripgrep with bounded process output and literal exclusions, then admits matches through the same workspace's file permissions. Closing a request cancels outstanding blocking reads or the managed search. Shutdown waits for admitted operations to release their leases.

## Alternatives considered

**Use the native file-opening action for content.** That action hands a verified path to an external application. Preview needs the content and version in the requesting Web Session.

**Return whole files as JSON.** A text reader needs one line window. A binary reader can use raw bytes with separately conveyed length and version.

## Consequences

Rust's Web reads stay within the Session workspace and refuse linked targets. DeepSeek uses its composed filesystem's broader read authority. Rust uses separate polling routes for files and directories rather than the generated multipart and watch protocol understood by DeepSeek's Client. The Deliverables preview covers plain text.

## Verification

The [HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-workspace-file-content.rs) checks live and cold Session admission, bounded text and raw bytes, directory invalidation and same-path recreation, error handling, and immutability of the transcript. Focused browser coverage exercises plain-text rendering, pagination, version changes and closing an active preview.
