# Native CI execution

Status: completed
Updated: 2026-12-14

## Objective

Run the [native CI redesign](native-ci-redesign.md) with the [Rust Desktop CEF changes](native-cef-browser.md) on codex/native-ci-20261212. Verify the required checks on the pushed commit without merging or releasing.

## Plan

- [x] Check the base and inspect failed jobs.
- [x] Repair coverage, legacy tests and native permission verification with the original gates in place.
- [x] Publish the branch, start the pull request workflow and verify its head SHA.
- [x] Resolve outstanding failures and record the final verdict.

## Evidence

The remote main ref and local base match 9fe558f7ca. CI run 48942116889 reports test, duplication, coverage and replay failures. Windows CEF run 48942116846 reports a site grant with effective permission prompt. Keep personal profile data and credentials out of all jobs.

## Local verification

The rebuilt Windows CEF worker passed its 15 tests. Legacy Desktop passed 19 tests and the real site policy write and restore phases. All nine Rust CEF package checks passed with the rebuilt worker. [Web Host compatibility](../notes/implemented/testing/2026-12-12-web-host-ci.md) covers the replay and discovery changes. Linux-only shell scenarios still require the hosted replay.

The scoped suites for the previously uncovered sources reached 100% on all four metrics. The complete repository run still belongs to GitHub. Local build, duplication, 28 documentation gates, the Rust Host discovery fixture, 27 Web regression tests in ten files, all four real CLI smoke cases and both startup tests passed. Keyless Windows headless replay passed. Linux replay from the Windows checkout hit the WSL filesystem timeout.

## Hosted verification

[Draft PR 2](https://github.com/MaiHongPhong2010/Hydra-Harness/pull/2) targets main. [Run 48982433636](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/48982433636) selected all native targets on 1c089bb6cb. A rejected launcher probe left exit code 11 in the Actions shell. The lifecycle test now runs in a fresh PowerShell process and retains failure propagation. A dependency license contained CRLF and the previous formatter receipt hashed those bytes before Git normalized the combined notices. Generation now writes LF before hashing the combined notices while retaining raw checksums of each dependency.

[Run 48983087236](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/48983087236) on 457fc6ec51 passed static checks, Node 22.19 and 26 compatibility, Wine, Python SDK and runtime. All 18,606 executed Node coverage tests passed. The Schedule time zone input missed one callback on UTC. Both UTC and Asia/Ho_Chi_Minh now cover it. The only Web replay mismatch was a temporary workspace name in the paged-history fixture. Its three local tests pass with an explicit breadcrumb check.

Linux x64 and ARM64 reported the same 38 Rust Host failures. The fixes address [directory synchronization](../notes/implemented/bug-fix/2026-12-12-native-directory-sync.md) and stale namespace counts. On Windows the [ConPTY startup marker](../notes/implemented/bug-fix/2026-12-12-native-persistent-shell-conpty-start-framing.md) and the existing Minimal shell policy test pass. The two tool inventory snapshots match the actual HTTP responses with Ralph present. The macOS bridge cancellation fixture waits for the child operation it cancels. The CEF startup callback probe covers protected Host port selection and rejects both missing and altered switches.

Local Windows verification on the second round passed all 574 Rust HTTP tests, 942 Host unit tests and 52 bridge tests. Cargo reused the release dependency cache with optimization disabled for the application crate during the local diagnostic build. The production workflow uses the original locked release profile. The package builder staged 54 browser bundles and the native release smoke verified CLI, SDK, ACP and Web behavior. The Browser agent fixture passed on the built CLI, packaged Rust Desktop, Web and Headless. The two files with Windows-only coverage gaps reached 100% on all four metrics.

Windows ARM64 also missed valid nested instructions when the recorded path differed from the canonical working directory. A local junction reproduced the lost scope. The updated Rust Host passed 943 unit tests with seven existing exclusions, the junction replay and 19 focused HTTP cases. The complete extracted Windows CLI smoke passed. All nine checks passed on the reconstructed CEF package with the updated worker.

[Run 48988201893](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/48988201893) on 16848295ef passed Node coverage with 18,610 passing tests, all 47 observational Windows gates, Web replay, Python and the CEF preview including permission write and restore. Linux x64 and ARM64 passed the Rust unit suites and reported the same six HTTP failures. The supervised Browser transport, desktop display and mapped-image copy policy are covered by the follow-up checks.

The six Linux HTTP cases passed on Ubuntu 22.04 WSL with the Host compiled independently of Desktop. This also exposed the missing explicit parsing feature on the existing time dependency. macOS ARM64 passed the Browser profile layer and then reported a failure resolving the process time zone. Native jobs and isolated subprocess fixtures use UTC.

Both Windows runners passed 943 Host unit tests and 573 of 574 HTTP cases. On x64 a clean terminal reproduced the missing ConPTY start marker with an erase-character control. On ARM64 the connector fixture timed out while polling for a specific final result. The test now uses the same PowerShell 7 executable as the native shell suite and reports a terminal mismatch immediately. Both failing scenarios passed together in a local clean terminal with their original deadlines.

The macOS Intel runner could not reacquire the launcher profile immediately after dropping its owner. A Linux descriptor probe reproduced the retained lock and verified explicit unlock. All four launcher environment tests passed locally on Windows, including the new duplicate handle regression. The wider WSL diagnostic passed 557 of 565 HTTP tests on the first pass and six more in isolation. Two tests expect Linux desktop integration instead of WSL's Windows opener. Both passed on hosted Linux in run 48988201893.

[Run 48995181746](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/48995181746) on fe6e794620 passed Node, Python, the CEF preview and all 571 HTTP tests on both Linux architectures. WebKitGTK failed the workspace selection on x64 and the dark pop-out check on ARM64. The macOS ARM64 TLS failure reported an excessive certificate lifetime. All 13 TLS cases, including expired certificate rejection, passed locally on both Windows and Ubuntu with the short-lived test certificates.

Windows x64 passed all 574 HTTP cases, the extracted CLI, native package and both Agent cookie runs. Windows ARM64 passed HTTP and reported a viewport placement timeout without coordinates. The updated probe rejects a replaced element and tests the original two-pixel tolerance independently on both axes and dimensions. The macOS worker [cleanup change](../notes/implemented/bug-fix/2026-12-12-native-workflow-darwin-worker-reaping.md) passed eight focused Windows HTTP cases and eight in a separate Unix build with that cleanup branch enabled.

The Linux release checks passed in WSL with GTK and WebKitGTK from Ubuntu 22.04 packages extracted into a private runtime. The full set of eight post-extraction integration commands passed on one build, including WSL bootstrap, terminal workspaces, Browser, Files, General, notifications, shortcuts and zoom. The [GTK fix](../notes/implemented/bug-fix/2026-12-13-native-linux-appearance.md) keeps the website on the system palette. The native release smoke separately checked the packaged Web frontend, CLI, SDK, ACP and the denied outside write.

The Windows CLI run encountered one Agent cookie timeout. The same cookie case and then the complete CLI run passed without assertion or deadline changes. All 65 bridge tests and four environment tests passed. The Windows and WSL diagnostic builds disabled application optimization locally. GitHub still builds the locked release profile.

The Intel macOS runner passed all 24 launcher cases, including the profile lock regression. Its 61-minute cold compilation and the HTTP suite left under 15 minutes for the executable build, both package checks and artifact uploads. The HTTP errors matched the certificate and worker failures on ARM64. Only the Intel job has a longer overall deadline. The individual application and permission checks keep their deadlines.

The first hosted package extraction passed assembly, launcher and Host isolation. All six Agent scenarios failed before Host readiness with Windows access denied after privilege reduction. The package and preview now share the same profile preparation. Local checks rejected nested, nonempty and outside directories, verified the elevated command arguments with mocks and confirmed no ACL commands ran under an ordinary token. Hosted CI exercises the actual elevated-to-standard transition.

[Run 49003838390](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/49003838390) on 918bd79b43 passed coverage, all 47 Windows Node gates, CEF preview, Linux ARM64 and Windows x64. GitHub reported no available macOS ARM64 runner before assigning the job. Linux x64 passed Browser and Files, then failed the GTK dark-default assertion in General. Ubuntu 22.04 with the GTK portal reproduced that failure. The updated General fixture passed with that portal and in a separate session without the portal.

Windows ARM64 passed 943 Host tests and 576 HTTP tests, then reported a Windows sharing violation during the Files rename and move scenario. A delayed save reproduced the failed read in the old probe. The new probe made one read after the editor confirmed the save and rejected stale text, a missing editor, an uncleared marker and a post-save read error. Five successive Windows x64 Files runs and the Linux X11 drag test passed.

Intel macOS passed the launcher, 942 Host tests and 571 HTTP tests, including TLS and worker cleanup, before the CLI Browser pane failed to become ready. Wry 0.58.2 reports a missing URL for an unvisited WKWebView. The macOS fixture now checks a blank tab before navigation. The Windows package passed all nine checks on the hosted runner, including the six Agent scenarios under a standard token.

[Run 49012243678](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/49012243678) on dd5cd6704c passed all four coverage metrics and both CEF site permission phases. Linux builds with GTK needed an explicit u64 bound in the pop-out report test. The corrected launcher suites passed 38 tests on Ubuntu and 72 on Windows. The Windows Node job timed out on SQLite child recovery. The instrumented local run took 374 ms for that case, and the combined Agent Teams and tool suites passed 78 tests with full service coverage. The fixture deadline remains 15 seconds.

The Web replay lost the Workspace actions button between hover and click. The revised workspace scenarios passed all 13 cases in a real Chromium replay with unchanged snapshots.

The macOS ARM64 runner timed out waiting for a Workflow request. Restricting the Linux Host and HTTP test process to three CPUs reproduced the same failure. With two concurrent agents explicitly configured for the parallel fixture, all six Workflow HTTP tests passed on that same CPU set and on Windows. The expected transcript and the ten-second wait did not change.

Windows x64 passed. Windows ARM64 passed Files and then reported null Browser placement despite stable dimensions. Opening Settings late in a Windows x64 diagnostic build reproduced this symptom. The new probe passed both cookie phases with that dialog and on a fresh build without the diagnostic change. Regression cases keep unrelated dialogs open and require native placement after dismissal.

[Run 49020288693](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/49020288693) on e12a49089a passed the 47 Windows Node gates, 10 snapshot and artifact gates, Linux x64 and macOS ARM64. The Linux ARM64 Code Mode deadline case returned a QuickJS interrupt instead of the expected timeout. The worker and Host now agree on deadline output. Seven unit tests and two HTTP scenarios passed on both Windows and Ubuntu. A separate replay on each platform confirmed that reopening the session restores the timeout and the next successful result. The 30-second deadline and the original exact output assertion remain in place.

[Run 49026052806](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/49026052806) on 0a86a0f46e passed both Linux architectures, macOS ARM64, Windows x64, CEF preview, the four Node coverage metrics and all 47 Windows Node gates. Windows ARM64 observed the expected cookie at write and read but timed out waiting for an Agent tab. The log did not distinguish the end of the read from the next launch.

The Browser fixture now waits for the requested conversation before binding, uses a distinct model tool call ID for each phase and reports which phase failed. The CLI selects a model after binding, so the correct composer can already be visible while input is disabled. Windows x64 passed all 82 bridge tests, the CLI cookie fixture and the packaged Rust fixture, including login recovery and refused cross-chat access. Approval, cookie and timeout checks remain in place.

The Node 24 artifact job also runs the built CLI headless. The local headless run passed form interaction, capture, navigation and stale element rejection with a loopback model. Two extra Windows Desktop repetitions passed on four CPUs. The third repetition was stopped to continue local Node verification headless.

The Windows CEF package passed all nine checks in the same run. macOS Intel passed 943 Host unit tests and 570 of 571 HTTP tests. The title cancellation fixture timed out receiving a model request. Its 100 ms setting could expire during durable logging or catalog resolution. The revised fixture checks that the configured two seconds elapse before the pending title is cancelled. The aggregate rejected both platform failures.

[Run 49034347672](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/49034347672) on 327b69c87f passed the Node headless Browser, ten consumer gates, 47 Windows gates and both Linux Desktop targets. Linux coverage reached 100% on all four metrics but the PowerShell terminal test saw only echoed input. The same test passed three separate runs on WSL Ubuntu with PowerShell 7.6.10, Node 24.24.0 and a real PTY. Windows also passed it. The terminal sources and coverage gates remain unchanged.

Windows ARM64 reached the cookie server for write and read. The isolation chat had no matching visible composer before navigation. The CLI fixture now opens both chats by ID in one workspace and selects the model before reload. A headless three-launch replay with a loopback model reopened the writer with a completed turn and created an empty, distinct isolation chat. The Web UI showed the matching composer at 1024 pixels under CPU and network throttling. The local replay did not reproduce the ARM64 failure.

## Earlier verdict

[CI run 49042519999, attempt 2](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/49042519999/attempts/2) passed all 21 jobs, including the aggregate, on [commit e25747ad44](https://github.com/MaiHongPhong2010/Hydra-Harness/commit/e25747ad441b7a10b3ef0d2550edc7d01feb4d97). The local, remote and [PR 2](https://github.com/MaiHongPhong2010/Hydra-Harness/pull/2) head SHAs matched. All six Desktop targets passed. The PR remained open and unmerged. The version tag step was skipped.

Linux Node 24 passed 18,611 tests with 41 skips. Windows Node 24 passed 18,106 with 33 skips and all 47 gates. Both reported 100% on all four coverage metrics. The headless CLI Browser passed after ten artifact and snapshot gates. Windows ARM64 verified persistence and cross-chat isolation through both launchers. The CEF preview verified site permission write and restore under a standard token. The final package [receipt](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/49042519999/artifacts/16652025833) passed all nine checks.

The first attempt failed on Intel macOS when the directory editor lost its typed path. The same job passed on rerun without a code or threshold change. Both logs contained an NSSpellServer timeout, so its role remains uncertain. No additional commit or release followed verification.

## PR 2 follow-up

[Run 49083943371](https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/49083943371) on b0c4fe15a9 reported five failures. The Web browser replay diverged at the standalone workspace selector and the command menu. The shared lifecycle page retained its menu after the failed assertion. Both Windows Desktop targets timed out after starting the restricted Minimal shell. The Windows package could not download the missing x64 artifact. The aggregate correctly rejected the result.

- [x] Verify deterministic command ordering and both Web scenarios.
- [x] Verify the Windows Minimal shell with the original timeout and sandbox.

The current platform results are tracked on [PR 2](https://github.com/MaiHongPhong2010/Hydra-Harness/pull/2/checks).

The [PowerShell change](../notes/implemented/bug-fix/2026-12-14-native-agent-powershell-input.md) passed 15 shell unit tests on Windows x64. The restricted HTTP test timed out locally before the change and passed six times afterward. Both Minimal tests passed together with the original deadlines and write restrictions. The [command ordering change](../notes/implemented/bug-fix/2026-12-14-client-command-order.md) passed the 59 command tests, all seven lifecycle tests and both General settings scenarios on a fresh Web build. All 28 documentation checks passed.

The GUI run reported six timeouts and two worker startup errors under concurrent build load. A single worker ran the four affected files with the original timeouts. It passed 213 tests and skipped one.
