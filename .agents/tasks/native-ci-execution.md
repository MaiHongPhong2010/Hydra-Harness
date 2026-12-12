# Native CI execution

Status: in_progress
Updated: 2026-12-12

## Objective

Run the [native CI redesign](native-ci-redesign.md) with the [Rust Desktop CEF changes](native-cef-browser.md) on codex/native-ci-20261212. Verify the required checks on the pushed commit without merging or releasing.

## Plan

- [x] Check the base and inspect failed jobs.
- [x] Repair coverage, legacy tests and native permission verification with the original gates in place.
- [x] Publish the branch, start the pull request workflow and verify its head SHA.
- [ ] Resolve outstanding failures and record the final verdict.

## Evidence

The remote main ref and local base match 9fe558f7ca. CI run 48942116889 reports test, duplication, coverage and replay failures. Windows CEF run 48942116846 reports a site grant with effective permission prompt. Keep personal profile data and credentials out of all jobs.

## Local verification

The rebuilt Windows CEF worker passed its 15 tests. Legacy Desktop passed 19 tests and the real site policy write and restore phases. All nine Rust CEF package checks passed with the rebuilt worker. [Web Host compatibility](../notes/implemented/testing/2026-12-12-web-host-ci.md) covers the replay and discovery changes. Linux-only shell scenarios still require the hosted replay.

The scoped suites for the previously uncovered sources reached 100% on all four metrics. The complete repository run still belongs to GitHub. Local build, duplication, 28 documentation gates, the Rust Host discovery fixture, 27 Web regression tests in ten files, all four real CLI smoke cases and both startup tests passed. Keyless Windows headless replay passed. Linux replay from the Windows checkout hit the WSL filesystem timeout.

## Hosted verification

[Draft PR 2](https://github.com/MaiHongPhong2010/Hydra-Harness/pull/2) targets main. [Run 48982433636](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/48982433636) selected all native targets on 1c089bb6cb. A rejected launcher probe left exit code 11 in the Actions shell. The lifecycle test now runs in a fresh PowerShell process and retains failure propagation. A dependency license contained CRLF and the previous formatter receipt hashed those bytes before Git normalized the combined notices. Generation now writes LF before hashing the combined notices while retaining raw checksums of each dependency.
