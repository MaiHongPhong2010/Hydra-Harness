# Native coding verification

Status: completed
Updated: 2026-12-14

## Objective

Separate a completed Headless turn from a passing caller-selected check. Improve native coding guidance and capture visible checks, hidden bug cases and regression outcomes in a keyless application evaluation.

## Plan

- [x] Reproduce misleading completion, stale test evidence and insufficient tests with a loopback provider.
- [x] Use the existing Shell runner and session sandbox after the agent stops. Preserve the default CLI.
- [x] Verify the compiled application, update the native reference and record limitations.

## Verification

Windows x64 release Host built with desktop,rust-host. The packaged [coding evaluation](../../apps/desktop/tests/native-coding-eval.mjs) matched the seven expected outcomes and passed six CLI controls, including the unflagged CLI, guidance opt-out, disabled Shell, invalid command, failed model turn and check timeout. The [native smoke](../../apps/desktop/tests/native-release-smoke.mjs), lint and 28 doc-sync checks passed.

## Limits

The [decision](../notes/implemented/feature/2026-12-14-native-coding-verification.md) records the scope of the acceptance check. Scripted tests do not measure model ability. Other platforms, interactive Ctrl+C and live providers were not exercised locally.
