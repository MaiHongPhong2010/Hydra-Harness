# Agent Note: CEF disposable profile paths on Windows

Status: implemented

## Problem

The Windows Desktop CEF smoke created its Hydra home below the checkout or portable installation. CacheStorage appends a default-profile directory, an origin hash, a cache UUID and its index path. A long installation path therefore makes CacheStorage.open fail with UnknownError while cookies, IndexedDB and OPFS still work. Rust can create that profile directory because its filesystem APIs accept paths beyond Windows MAX_PATH, so successful directory creation does not establish CEF storage support.

## Decision

Disposable smoke and fixture homes use a random `hcf-` directory under the system temporary directory. Before creation, Windows checks the complete pinned CacheStorage index path in UTF-16 code units against MAX_PATH. An overlong temporary root fails before Host startup with the selected path and instructions to shorten TEMP and TMP. Regular lab launches use the checkout's `.hydra-build/cef-lab/hydra-home`. Disposable profiles remain available for inspection after shutdown.

## Alternatives considered

**Increase the shutdown deadline.** The failing long-path fixture exits gracefully after its storage error. More shutdown time cannot create the missing CacheStorage index.

**Set TEMP without moving the smoke home.** The checkout-based smoke home ignores TEMP, so changing the environment alone does not shorten CEF's storage path.

**Change the normal lab profile.** The observed failure comes from disposable homes nested below a long installation. Moving persistent lab data would introduce a separate migration and ownership decision.

## Consequences

Disposable storage tests use a path independent of installation depth. The Windows guard depends on the pinned CEF CacheStorage layout and must be revisited when that layout changes. A caller with an unusually long TEMP receives a startup error before the fixture mutates browser storage. Temporary profiles retain the existing diagnostic lifetime and can be inspected after the owned worker exits.

## Verification

The exact installed preview.8 worker passes the same IndexedDB, OPFS, CacheStorage and service-worker fixture under a short D home. A long D home returns CacheStorage UnknownError with the other stores intact. Both compiled Rust path tests pass, and the rebuilt launcher rejects an overlong TEMP before Host startup. The full profile-data fixture completes cache deletion, site-data deletion, persisted-history clearing, Background Fetch cancellation and graceful worker shutdown with the rebuilt launcher and a 30-second diagnostic seed-stream wait. The six-second fixture wait intermittently expires before the first stream request. The site-permissions fixture passes through normal lab startup.
