# AGENTS.md — GitHub Actions

Run Windows jobs on Windows runners under native `pwsh`. The required `windows` job uses Windows Node under Wine on Linux. The complete `windows-native` job reports independently and follows `HYDRA_CI_FAILOVER_WINDOWS`.

[Primary CI](workflows/ci.yml) handles pull requests, selected branch pushes and manual runs. Keep native change selection in the [planner](scripts/native-ci.mjs). Keep the required `all checks passed` job unconditional and check every planned result, including the [Desktop](workflows/desktop-rust.yml) and [CEF](workflows/browser-cef.yml) workflows. Called workflows use distinct concurrency groups from their caller.

[CI master](workflows/ci-master.yml) owns the `master` push standby drills, Wine cache seeder and manual reference runs. Keep the standby jobs out of pull requests. See the [failover runbook](../.agents/notes/implemented/process/2026-07-26-ci-failover-runbook.md).
