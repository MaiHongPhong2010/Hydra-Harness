# Agent Note: Windows CEF preview CI

Status: implemented

## Problem

The regular Rust Desktop matrix builds the Tauri launcher. It cannot establish that the separate Windows x64 CEF preview compiles, cleans up its workers or retains assigned-tab authority. Profile migration also imports built workspace libraries and cannot run in the unbuilt source coverage lane.

## Decision

A separate Windows job builds the Host, renderer, preview shell and locked sandboxed CEF worker. It runs the startup callback regression and the existing private-desktop fixtures for shutdown, assigned-tab input and site permissions. Every native command propagates its failure, and fixture receipts are retained on failure. Profiles and build outputs live in the job's temporary directory. The [hidden worker decision](2026-12-05-hidden-cef-worker-shutdown.md) continues to own fixture isolation and acceptance limits.

The static job validates the maintained CI, Desktop, CEF and issue-policy workflow definitions with pinned Actionlint. Optional embedded shell/Python linting stays with the owning checks. Runner-dependent Cargo paths are resolved after runner allocation and published through `GITHUB_ENV`; the job-level environment cannot use the `runner` expression context.

Desktop fixtures request a standard-user process token. An elevated launcher derives the Windows restricted LUA token with maximum privileges disabled and policy enforcement retained, verifies that it is not elevated, and uses `CreateProcessAsUserW` with the existing suspended creation, inherited pipes, private desktop and owned Job. The receipt records `standardUser`. Microsoft [documents the WebView2 failure on an administrator's custom desktop](https://github.com/MicrosoftEdge/WebView2Feedback/issues/2005); running the shell with the normal application privilege level retains private-desktop isolation and Chromium sandboxing.

The fresh disposable home grants its creating user's SID inheritable access and uses medium integrity when the fixture launcher is elevated. `TEMP` and `TMP` point inside that home. This lets the restricted process create its profiles and worker temporary files without changing permissions on the checkout, cached binaries or the user's home.

Before builds, a standard-user preflight creates and reads a file in that home and runs the Python to Node to Python chain on the same private desktop. The full fixture uses the same check. A failing privilege or process-chain check stops the job before dependency and native builds; its receipt is retained alongside the native receipts. Desktop startup errors identify profile-directory creation and Host launch separately.

The private desktop grants access explicitly to its creating user's SID and SYSTEM at medium integrity. Its access is independent of inherited window-station permissions. The input desktop and window-station permissions are unchanged. Preflight identities include token elevation and integrity for both Python processes.

The restricted token also uses medium integrity and a default object ACL granting its user and SYSTEM access. This ACL applies to its process, thread and IPC objects. The [process creation API](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-createprocessasuserw) takes default object security from the supplied token. Administrator-group and maximum-privilege filtering remain enforced. Both preflight processes must report non-elevated tokens at medium integrity.

The profile-import suite runs in the built-bin smoke after its build dependency. Source coverage retains its existing per-file thresholds. The session pop-out smoke invokes the native session-window API used by the Rust UI. The separate `window.open` related-window route is outside that smoke's acceptance. The issue-policy workflow continues to check out trusted default-branch code and resolves API repository identity from GitHub's event environment before validation.

The site-permission receipt retains persisted Chromium location/notification settings and the current user's and machine's Windows location consent, policy and service-start values before removing its disposable profile. These reads do not change permission decisions. Persisted values are diagnostic evidence, not a substitute for the page's effective permission assertion or a direct RequestContext query.

The Browser lab source suite uses real parent and child loops, the in-process spawn provider, scoped tool registration and disposable SQLite databases. Only model replies and native transport are fixtures. Scripted-model assertions propagate to the test because the loop can convert adapter exceptions into ordinary task failures. Tests call the registered executor to establish that schema validation rejects non-finite coordinates and out-of-range click counts before native input. Coordinate bounds and current-tab authorization remain runtime checks. Admission stays reserved through cleanup, so only the admitted task can release the active slot.

## Alternatives considered

Replacing the Tauri matrix with the CEF job would drop supported platform checks. Running profile migration tests before building their dependencies makes a clean checkout fail module resolution. Relaxing coverage or treating smoke failures as success would hide incomplete integration.

## Consequences

CEF validation adds a Windows x64 job and a Chromium build/download cost. It needs no provider credentials, user profile or model. It does not prove physical input, user-desktop focus, real-model completion or the BrowserGym cutover thresholds. CEF remains opt-in until the separate benchmark acceptance criteria pass.

The native build cache includes Cargo dependencies and the two build directories, keyed by Rust version and lockfiles. It is saved before live fixtures so a fixture failure does not require another cold Chromium build. Disposable profiles, observations and receipts are outside that cache.

## Verification

Focused workflow and SkillRegistry tests pass (61), as do seven built profile imports and the local Windows fixtures. On the hosted elevated runner at 335da6823f, preflight, native builds/tests, startup regression, four shutdown scenarios and assigned-tab input/takeover pass. The site-permission write fixture fails because geolocation remains `prompt` after an allow rule. The regular platform release smokes also fail. These failures block merge. The separate related-window route failed a local system-link bridge check and is not certified by the native-API smoke.

A Windows source coverage run at 12f039e309 passes 17,315 tests with 33 configured skips across 980 passing suites. All client files reach per-file 100% together. The unchanged gate rejects only two Host modules whose remaining POSIX branches have separate Linux per-file 100% evidence. Lines and functions reach 100%; statements and branches each lack those two platform counters. The configured heavy-suite exclusions are unchanged. These results do not certify native fixtures or the separate uninstrumented gates; the merge remains blocked.

The preference control, General-section filtering and directory-picker component suites pass 100 cases with per-file 100% for PreferenceRow, GeneralSection and DirectoryBrowser. DOM interactions verify rejected saves retain accepted values, filtering respects page/group/row labels, and a closed directory dialog ignores late confirmation results.

Appearance, Personalization and Jev pass 126 source/component cases with per-file 100% across their source modules. Real settings scopes preserve independent global/workspace instruction drafts; a workspace hides global memory controls and ignores an outstanding global response. Rejected appearance saves retain the accepted theme. Jev's failure state carries the attempted choice for Retry, and its native disabled Apply button owns admission while read-only or saving; an unreachable duplicate guard is removed without adding coverage exclusions.

The Jev bundle rebuilt from current source passes all four existing assembled Chromium/Host replay cases with unchanged goldens. The complete GUI source suite passes 5,138 cases and its two existing skips; doc-sync passes all 27 leaves. These checks do not replace a complete artifact build or native Desktop verification.

Permission settings pass 21 source/component cases with per-file 100% across their package. Native DOM controls require acknowledgement before enabling Auto-Pilot and restore workspace access when disabled. Accepted defaults retain failed-session details for retry, normal resets unset the override, and document changes rebind the row without leaking controllers.

Agent-preset settings pass 170 source/component cases with per-file 100% across their package. Tests reset addressed overrides, preserve newer workspace stages when stale requests settle, and keep Settings document selection independent from the conversation's current/recent workspace. Label rosters follow workspace changes and trust notifications, while global fallbacks reuse their own controller.

Settings base and shell pass 126 source/component cases with per-file 100% across both packages. Targeted reads reject another document's answer, cached scopes retire their subscriptions and trust failures remain attached to the selected workspace. The trust dialog is mounted only with a concrete workspace and passes that id to its mutation; pending dismissal cannot submit twice. The document action uses the required reader target, new workspace mirrors use the cached-global invariant, and preference projections use ids already required by list-slot registration. These changes remove unreachable fallbacks without adding coverage exclusions.

Both rebuilt Settings bundles pass 14 assembled Chromium/Host replay cases with unchanged goldens; the GUI source suite passes 5,170 cases and two existing skips. The scaffold pins its visible task-root suffix with a literal slash, keeping fixture text identical across Windows and POSIX without changing native production paths or snapshot normalizers.

Workspace UI and suggested prompts pass 188 source/component cases with per-file 100% across both packages. Task storage remains outside folder groups and search labels; chooser failures, disappearance and typed roots stay owned by the task-root preference. Suggested choices fill drafts, refresh explicitly, ignore late batches after disablement, retain accepted settings after refused acknowledgements and send requests to the receiving session.

Plugin configuration passes 161 cases and inventory passes 86, each with per-file 100% across its source package. Workspace tabs and MCP/hook removals retain their selected document. Inventory verifies policy acknowledgements, partial-save failures, inherited resets, remote-browser refusal and matching workspace invalidations. Reset buttons capture their supplied operation, removing the private handler's unreachable absence check while preserving failed-reset feedback and disposal behavior.

Models passes 422 source/component cases with per-file 100% across the package. Processing speed follows the receiving session's recorded request route and reported finish tier, ignores late catalog/history responses and refuses unchanged save acknowledgements. Account fetching distinguishes missing accounts, unsupported transport and read-only state; model defaults retain failed drafts through conflict recovery. Discovery retains input modalities for existing and new models. The generation submit callback passes its rendered namespace explicitly, removing an unreachable missing-namespace check.

Both rebuilt Models/inventory bundles pass 24 existing assembled Chromium/Host replay cases with unchanged goldens. The GUI suite passes 5,215 cases and two configured skips when run separately from documentation builds. A prior simultaneous run timed out on the unchanged 4,001-file Host fixture; the exact case passes in 540 ms alone with its 5,000 ms timeout retained. No Host test or timeout changes are needed.


The Web app's 27 source cases reach per-file 100% across its modules. Real HTTP requests verify the Desktop identifier's canonical Host and method checks, one-time environment consumption and route disposal. The instruction loader's 156 passing source cases and one existing Windows skip retain per-file 100%, including file-touch projection through an aliased session directory. Local POSIX replay still times out without changing expected outputs or deadlines.

The API proxy's 508 passing cases and one existing Windows skip establish per-file 100% for native path dispatch, session request validation and both fetch carriers. Desktop replies are scripted; these tests do not verify a native file-opening gesture. The subagent group's 673 passing cases and two existing skips establish per-file 100% for child composition, including refusal of an unscoped recipient. Terminal tool tests wait for an admitted send before cancelling; twenty passing cases and one existing skip reach per-file 100% across that package. No threshold or acceptance timeout changes.

Account-auth's 671 keyless cases reach per-file 100% for Antigravity, ChatGPT and account configuration. The complete LLM group's 1,705 cases also reach per-file 100% for the runtime and pi-ai adapter. They verify detached capability arrays, stale tier removal, malformed SDK payload rejection, exact-id modality recovery, unexpected storage failures and HTTP-date retry instructions. Account stores are disposable and provider responses are scripted or served locally; these are not real-account inference results.

The workspace registry's 53 cases pass on Linux with per-file 100% across its source modules; Windows passes 52 and skips the POSIX-only refusal of a stored Windows task root. Real filesystem operations retain both a pre-create refusal and a failed nonempty-directory cleanup. The SDK server's 37 cases pass with per-file 100% across its source modules, including a real Loader preset mount and an explicit output cap sent to a local model endpoint.

Preset ownership passes 146 cases on Windows and Linux, including two selected workspace-configuration cases. All eight preset modules reach per-file 100% on Linux. Cases cover directory links within the authoring root, native filesystem failures, selection-event deduplication, settings-layer ownership and root revocation between discovery and agent publication. POSIX mode checks use temporary RAM-backed files because DrvFS does not retain their permission bits. The cached Linux Loader binding enables its normal internal-import path without changing vendor code.

The JSONL backend's 252 cases pass and its index module reaches per-file 100%. Public storage hooks find uncached artifacts and refuse missing ones, preparation stays unpublished, duplicate physical encodings fail, and settings-provider replacement leaves restart-only encoding unchanged. A programmatic provider wrapper verifies omitted configuration defaults. Format helpers are unchanged and are outside this focused module claim.

The complete Browser lab source suite passes 238 cases with per-file 100% statements, branches, functions and lines across its three modules. It verifies fresh child contexts, assigned frames, approved uploads, cancelled admission, invalid native replies and six-step route retention across two tasks. The Host no-emit check also passes. Native CEF and real-model results remain separate requirements.
