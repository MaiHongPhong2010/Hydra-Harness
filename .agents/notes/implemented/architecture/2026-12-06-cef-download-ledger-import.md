# Agent Note: CEF download history import

Status: implemented

## Problem

The Electron Browser keeps completed and interrupted transfers in its app-owned profile. A CEF profile can already have a completed migration marker for browsing history and bookmarks while the download manager lacks those transfers.

## Decision

The installed Desktop importer reads the Electron download ledger through the same snapshot as browsing history. A separate durable marker allows the download migration to run once against an already migrated CEF profile. The CEF Host commits the merged ledger and marker together before serving Browser Settings, preserving existing records and limiting the result to the normal download history capacity.

## Alternatives considered

**Reuse the browsing-history marker.** Existing profiles would skip the download import. Resetting that marker would also reintroduce history rows the user had removed.

## Consequences

Completed downloads on local drives and WSL shares retain their paths. Opening a record requires its file to be present. Interrupted, cancelled and formerly active transfers remain descriptive entries. Completed entries with other paths remain visible in history. The import preserves the original files and ledger.
