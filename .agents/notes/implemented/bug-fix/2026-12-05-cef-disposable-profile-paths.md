# Agent Note: CEF disposable profile paths on Windows

Status: implemented

## Problem

The Windows Desktop CEF smoke created its Hydra home below the checkout or portable installation. CacheStorage appends a default-profile directory, an origin hash, a cache UUID and its index path. A long installation path therefore makes CacheStorage.open fail with UnknownError while cookies, IndexedDB and OPFS still work. Rust can create that profile directory because its filesystem APIs accept paths beyond Windows MAX_PATH, so successful directory creation does not establish CEF storage support.

## Decision

Disposable smoke and fixture homes use a random `hcf-` directory under the system temporary directory. Before creation, Windows checks the complete pinned CacheStorage index path in UTF-16 code units against MAX_PATH. An overlong temporary root fails before Host startup with the selected path and instructions to shorten TEMP and TMP. Regular lab launches use the checkout's `.hydra-build/cef-lab/hydra-home`. Disposable profiles remain available for inspection after shutdown.

The profile fixture forwards remote seed exceptions through its receipt endpoint and asserts the reported value. Background Fetch seeding allows 20 seconds for two streamed chunks before clearing data. The fixture still proves that the transfer remains active after its originating tab closes, then verifies its cancellation and removal of its service-worker registration. The overall 90-second smoke watchdog and application timeouts apply throughout.

The portable PowerShell launcher connects the GUI executable to Out-Host before reading LASTEXITCODE. The pipeline supplies the child's actual exit status while the call operator retains argument-array quoting and the app directory remains the working directory. stdout and stderr keep their existing streams.

## Alternatives considered

**Increase the shutdown deadline.** The failing long-path fixture exits gracefully after its storage error. More shutdown time cannot create the missing CacheStorage index.

**Set TEMP without moving the smoke home.** The checkout-based smoke home ignores TEMP, so changing the environment alone does not shorten CEF's storage path.

**Change the normal lab profile.** The observed failure comes from disposable homes nested below a long installation. Moving persistent lab data would introduce a separate migration and ownership decision.

**Treat Background Fetch registration as an active transfer.** Registration precedes the first scheduled HTTP request. Clearing a registered job before it starts would omit the fixture's proof that clearing cancels an in-flight download.

**Read LASTEXITCODE after a direct GUI call.** The isolated packaged negative returns zero through that path. The pipeline supplies a real wait without another process or a command-line quoting layer.

## Consequences

Disposable storage tests use a path independent of installation depth. The Windows guard depends on the pinned CEF CacheStorage layout and must be revisited when that layout changes. A caller with an unusually long TEMP receives a startup error before the fixture mutates browser storage. Temporary profiles retain the existing diagnostic lifetime and can be inspected after the owned worker exits.

The separate [worker TEMP ownership decision](2026-12-05-cef-worker-temp-ownership.md) governs updater scratch files and descendant quiescence without changing disposable-home retention or this path preflight.

## Verification

The exact installed preview.8 worker passes the same IndexedDB, OPFS, CacheStorage and service-worker fixture under a short D home. A long D home returns CacheStorage UnknownError with the other stores intact. Both compiled Rust path tests pass, and the rebuilt launcher rejects an overlong TEMP before Host startup. The full profile-data fixture completes cache deletion, site-data deletion, persisted-history clearing, Background Fetch cancellation and graceful worker shutdown with the rebuilt launcher and a 30-second diagnostic seed-stream wait. The six-second fixture wait intermittently expires before the first stream request. The site-permissions fixture passes through normal lab startup.

The diagnostic run records the site-data job registration at 40 ms and its first stream at 4,767 ms. The all-data job registers at 118 ms and starts its first stream at 2,503 ms. Earlier six-second waits end with a registered job and no received request. The final 20-second fixture passes the full normal-launch profile smoke in 26.30 seconds, including active-transfer cancellation and graceful Host exit. The rebuilt launcher site-permissions smoke passes in 9.06 seconds.

The initial preview.9 ZIP passes startup, full profile-data deletion and site permissions. Its overlong-TEMP negative exposes a zero exit from the PowerShell wrapper despite the native executable's correct error. Piping the same GUI executable to Out-Host returns the expected exit 1 before Host startup in both a short installation path and a path containing spaces.
