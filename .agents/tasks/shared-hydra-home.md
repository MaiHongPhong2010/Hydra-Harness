# Shared Hydra home

Status: completed
Updated: 2026-12-15

## Objective

Use one profile for the installed native Desktop, Host and plugins, preserving both existing data sets.

## Plan

- [x] Update home and Desktop paths, instructions, tests and the [shared home decision](../notes/implemented/architecture/2026-12-15-shared-hydra-home.md).
- [x] Check the release executables with isolated Desktop, Host and Browser profiles.
- [x] Verify a private offline backup and the prepared profile, including absolute task paths.
- [x] Switch the installed pair and data directories, verify replay, file hashes and shortcut targets.

## Verification

Five library tests, ten installed profile, format and inventory tests and 87 Node tests passed. The staged release passed HTTP startup, saved conversation reload and the Windows Agent Browser restart, isolation and legacy login fixtures.

On Windows, the default installed launch returned HTTP 200 and shut down cleanly. Both shortcuts target the verified pair. The offline inventory replayed every session. The transferred profile retained the same session IDs, event bytes, Browser databases and credential bytes. Updated task paths resolve to existing directories and the relocated sessions retain their workspace associations. Both pre-transfer profiles and the earlier package remain available for rollback.
