# Native CI redesign

Status: completed
Updated: 2026-12-12

## Objective

Give pull requests and primary branch updates one verdict for the existing required gates and applicable native Desktop and CEF checks. Preserve the separate Windows observational lane, standby drills and all platform targets.

## Plan

- [x] Select native jobs from the complete Git diff and handle missing baselines conservatively.
- [x] Build Desktop and CEF in parallel and assemble the Windows x64 package from same-run files.
- [x] Verify the launch path, keyless fixtures, dependency verdict and negative cases.
- [x] Document the workflow, evidence and limits.

## Verification

The [native verdict decision](../notes/implemented/process/2026-12-12-native-ci-verdict.md) describes the routing and package handoff. Local actionlint 1.7.12 passed on five workflows. The workflow and client build tests passed 39 cases. The Browser runtime installer provisioned its own Chromium revision and all five Chromium correctness tests passed. Focused Oxlint, TypeScript diagnostics for the workflow spec and all 28 documentation gates passed.

Replayed the package job's PowerShell from the YAML with a native tar archive and worker files selected by the workflow patterns. Nine checks passed. The summary is at E:/Hydra-Build-Test/current/tmp/ci-assemble-proof-20261212/hcf/receipts/summary.json.

## Limits

The [execution record](native-ci-execution.md) tracks the draft pull request and GitHub checks. The previous GitHub run for 9fe558f7ca failed legacy CEF site permission verification (prompt instead of granted). Other existing failures include UI tests, coverage, duplication and snapshots. The installer fix addresses the missing Chromium revision. The existing assertions and thresholds still apply.
