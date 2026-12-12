# Hydra Desktop Browser lab

The Windows x64 lab embeds a sandboxed Rust/CEF browser in the Hydra Desktop Browser panel. Each `browser_task` creates a fresh child linked to the Hydra session that delegated it and reports the assigned tab ID. Only that child receives `browser_tab`, which reads versioned accessibility observations, accepts references issued in the child session, and checks recalled evidence against the live page. The user can select or open another tab while the child works on the assigned page. Hydra logs tool results in their respective sessions.

The Windows CEF worker enables Chromium's Network Service sandbox and grants read and execute access to its shipped runtime assets for restricted AppContainers. The CEF files must already allow that access or be in a location where the launching user can update their permissions. After repairing runtime permissions, the worker lets Chromium retry a sandbox launch from a profile with a recorded startup failure.

## Windows preview archive

Extract the Windows x64 preview to a writable folder with a short path. With Node.js 24 x64 on PATH and the Microsoft Edge WebView2 Runtime installed, open **Hydra.exe** in the extracted folder. It starts the CEF preview as a Windows application. The preview uses its own profile inside the extracted application. Sign in to model providers from Accounts for that profile.

The preview launches only its Rust/CEF worker. It keeps site data separate from legacy profiles; the profile importer below copies compatible records without altering the source.

To pack a preview, build the lab plugin and run `cargo build --release --locked --manifest-path apps/desktop/native/Cargo.toml --target-dir .hydra-build/desktop-native` from the checkout root. Use the release packer to produce the bundled Hydra CLI tarball and run `./packages/experimental/browser-lab/build-cef.ps1 -Release`. Pass the tarball and a new ZIP path to `pack-preview.ps1 -CliArchive <path> -Destination <path>`. The preview packer adds the Windows lab launcher, Host scripts, and sandboxed CEF runtime to the CLI archive. Verify startup and normal exit from an extracted copy with `./Launch-Hydra.ps1 -Smoke`.

For reusable build folders outside the checkout, pass the worker and Desktop Cargo output roots as `-CefTargetDir` and `-DesktopTargetDir`. The destination parent must exist. The packer stages beside the destination, publishes the completed ZIP, and removes staging when it exits through success or error handling. An interrupted process may leave a `.cef-stage-*` directory beside the destination for inspection and removal once packing has stopped.

The worker passes `--disable-default-apps` only to its Chromium browser process. This excludes unmanaged Windows registry and preinstalled extension providers while retaining mandatory/recommended policy providers and the explicitly loaded Hydra data-clear helper. See the [isolation proposal](../../../.agents/notes/proposed/architecture/2026-12-05-cef-unmanaged-extension-isolation.md) for pinned upstream behavior and pending native coverage. Run `python tests/cef-startup-config.py --output <scratch-directory>` from this lab directory to verify the browser and renderer switch lists with and without a protected Host port. The fixture rejects a missing switch and an incorrect port. It runs the startup callback without launching CEF.

Compact observations and text search skip inline layout text and static labels already present on their parent. Controls with the same label retain distinct references. The compact observation reports truncation when the remaining rows exceed its line or character budget.

## Continuous integration

Source tests run real parent and child loops with scripted model replies and a private CEF transport fixture. They verify scoped tools, tab authority, cancellation and revalidated SQLite recall. These tests do not start Chromium or establish model performance.

The [Windows CEF workflow](../../../.github/workflows/browser-cef.yml) builds the preview shell and locked sandboxed worker on Windows x64. It runs the startup callback regression and the private-desktop worker shutdown, assigned-tab input and site-permission fixtures. Fixture JSON receipts are uploaded even when a later fixture fails. These keyless checks use disposable profiles and do not run BrowserGym or authorize changing the default Browser. When called by [primary CI](../../../.github/workflows/ci.yml), it shares the worker with the [native CEF package check](../../../apps/desktop-rust/CEF.md#continuous-integration).

`build-cef.ps1 -Release -TargetDir <directory>` places Cargo output and the staged CEF runtime in the selected directory; without `-TargetDir`, it uses `.hydra-build/cef-lab`. The profile-import tests run after the Host build through the built-bin smoke, because the migration scripts load workspace libraries through their published exports.

[Rust Desktop](../../../apps/desktop-rust/README.md#other-native-entry-points) can start this worker with a reserved Host port. It requires the worker to report the same port before admitting commands. Run `python -B tests/cef-host-isolation.py --worker <absolute-worker-path> --temporary-root <existing-directory>` from this directory to verify protected requests and allowed network controls on a private Windows desktop.

## Verify worker shutdown without Desktop

The assembled Desktop fixtures launch WebView2 with a standard-user token and record `standardUser` for each phase. When the fixture launcher is elevated, Windows CreateRestrictedToken derives that token before the suspended Desktop process is assigned to its Job. The fresh disposable home grants that user's SID access at medium integrity; temporary files stay inside it. The direct worker shutdown fixture retains the caller's token. No fixture switches the input desktop.

Run `cef-desktop-site-permissions.py --probe-only --node <node.exe> --temporary-root <directory>` to check standard-user file access and the private-desktop process chain without building Desktop or CEF. The Windows workflow runs this preflight before its builds and retains the JSON receipt on failure.

Use Python 3.11 or newer on Windows x64 with an extracted or built sandboxed CEF worker and a short existing temporary directory. The fixture verifies private-desktop assignment with a benign child before starting the unpresented worker there. The user's desktop is never switched. It checks the hidden root, absence of worker foreground activation, and native focus at startup, after opening another tab, after clearing the disposable profile's cache, and during a pending prompt. It closes an idle tab, a private profile-data browser, a cancelled location prompt, and a pending prompt, without granting location access. Its JSON output includes artifact hashes, protocol frames, native focus samples, process exit, pipe EOF, profile cleanup and unrelated foreground changes.

```powershell
python packages/experimental/browser-lab/tests/cef-worker-shutdown.py --worker .hydra-build/cef-lab/debug/build/hydra_cef_worker.exe --temporary-root D:/hcf9tmp
```

This fixture checks isolated worker shutdown. Activation on the user's desktop, Desktop's shutdown deadline and the granted-location, notification-display and takeover scenario require separate acceptance runs.

## Verify site permission policy without delivery

Use the same Windows prerequisites and temporary-directory rules for the Site Permissions fixture. It checks actual page permission states for allow, block and reset, notification approval and refusal, location refusal, dismissal, takeover, stale replies and shutdown with a pending notification question. Location allow is queried without acquiring a position. The page never constructs a native notification, and its notification constructor guard rejects display attempts. It uses the worker's normal scoped browser input without Windows input injection.

```powershell
python packages/experimental/browser-lab/tests/cef-site-permissions.py --worker .hydra-build/cef-lab/debug/build/hydra_cef_worker.exe --temporary-root D:/hcf9tmp
```

The fixture also checks that a loaded blocked iframe prevents screenshot capture and a fresh document permits it. It records each operation's page state, protocol decisions, artifact hashes, native focus and cleanup, and supplies the worker's persistence acknowledgement directly. Host settings-file persistence, delivered locations, Windows notification presentation and the full Desktop lifecycle require separate acceptance runs.

The [private-desktop policy fixture](../../../apps/desktop/native/README.md#verify-cef-permission-policy-on-a-private-desktop) includes assembled Desktop, Host persistence, same-tab approvals, origin isolation, takeover, graceful shutdown and restored decisions after restart. Its private worker diagnostic separately verifies CEF site ALLOW and the page state imposed by Windows location capability. It neither changes Windows consent nor delivers a location or notification.

The [private-desktop input fixture](../../../apps/desktop/native/README.md#verify-assigned-cef-tab-input-on-a-private-desktop) verifies scoped native browser input on assigned tab A while user tab B is selected, takeover, rejected stale authority and fresh-controller recovery. It records page events without Windows input injection or a website overlay.

## Verify native pointer-window primitives

On Windows x64 with Python 3.11 or newer, run `python -B packages/experimental/browser-lab/tests/cef-pointer-window.py --temporary-root D:/hcf9tmp`. The existing temporary root must be writable. This bounded fixture uses an unswitched private desktop, benign child identity verification and an owned Job Object. It creates only authored Win32 windows, presents an ARGB layered child, checks styles, parent geometry, hit-test responses, a blocking negative control and directed messages, then removes its HWNDs, bitmap, device context and temporary directory. It launches no browser or model and sends no global input.

The probe does not certify CEF rendering or physical input. `RealChildWindowFromPoint` can return the layered HWND even when the explicit skip-flags query returns its underlay. The [native pointer decision](../../../.agents/notes/implemented/architecture/2026-12-05-cef-native-pointer-indicator.md) defines ownership, DPI, capture and real-CEF acceptance. While an agent's assigned tab is selected, accepted mouse input displays a native pointer above that viewport. Switching tabs, takeover or navigation removes it; returning requires fresh input. The indicator does not alter the webpage. Device-metrics emulation, pinch zoom and unverified native geometry hide it. The standalone probe alone cannot certify this product behavior; use the assembled fixture.

The [assembled private CEF indicator fixture](../../../apps/desktop/native/README.md#verify-the-native-cef-pointer-indicator) checks the rebuilt worker inside Desktop, including real HWND visibility, tab ownership, takeover, navigation, close and unchanged page evidence.

## Run on Windows x64

Run from the Hydra checkout in x64 Developer PowerShell with the workspace's Node.js toolchain, Rust MSVC, CMake and Ninja on `PATH`. Install the workspace dependencies before building the worker. The first Rust build downloads the CEF version pinned by `cef-worker/Cargo.lock` and embeds the CSS matcher from the workspace's pinned Playwright package.

```powershell
pnpm run build:lib:host
pnpm run build:lib:client
pnpm run build:web
cargo build --release --locked --manifest-path apps/desktop/native/Cargo.toml --target-dir .hydra-build/desktop-native
./packages/experimental/browser-lab/build-cef.ps1
Start-Process -Wait .hydra-build/desktop-native/release/hydra-desktop.exe -WorkingDirectory $PWD.Path -ArgumentList '--cef-lab --smoke-browser'
Start-Process .hydra-build/desktop-native/release/hydra-desktop.exe -WorkingDirectory $PWD.Path -ArgumentList '--cef-lab'
```

The direct Rust launcher finds Node on `PATH` and uses the built Hydra Host from the checkout. Explicit launch paths and `HYDRA_DESKTOP_*` overrides take precedence. The Rust CEF worker owns the browser and Chromium subprocesses. Native mode uses one Node Host for model calls, approvals, session logs, and plugin execution. WSL mode also runs the selected Linux Hydra Host.

Open an HTTP(S) page in the Browser panel before delegating. After applying the Browsing policy, `browser_task` claims the requested `tabId` or the tab selected at that moment. The subagent receives that ID before its first page read and keeps it for the task. The tab strip marks the agent's tab while you switch between pages. Opening an address while viewing the agent's tab creates a new tab. Back, Forward, Reload, and Stop loading apply to the selected user tab. **Stop and take over** or closing the agent's tab revokes the task's lease. The lab keeps its profile and memory under `.hydra-build/cef-lab/hydra-home`.

With a chat open, choose **Annotate** from the toolbar or page context menu, then click an element or drag a region. The picker can select an embedded frame as an element or capture a region over its contents. **Quick annotate** in the page context menu selects the element at the pointer. When the menu opens inside an embedded frame, **Quick annotate** selects the frame at that point and **Annotate** starts the picker. Hydra adds the selection to that chat's draft. Browser settings control whether to include a cropped screenshot. Escape, switching chats or tabs, and loss of user control cancel the selection. Set `HYDRA_CEF_LAB_SMOKE_ANNOTATION=1` to exercise the Windows annotation flows.

After the Browser worker exits unexpectedly, **Restore tabs** reopens the saved HTTP(S) addresses of user-controlled tabs and selects the previously displayed address when available. A new agent task starts with a new assignment.

Use **Find in page** or Ctrl+F to search the selected website, including its rendered frames. Enter and Shift+Enter move between matches, and Escape clears the search. The zoom percentage opens the website's zoom controls. Ctrl+plus, Ctrl+minus, and Ctrl+0 also change website zoom. When the agent controls another tab at the same hostname, zoom applies to the current user page alone. Set `HYDRA_CEF_LAB_SMOKE_PAGE_CONTROLS=1` and run the Windows Browser smoke with `--smoke-browser --smoke-browser-keyboard` to test these controls.

While the website has keyboard focus, F5 and Ctrl+R reload the user tab. Shift+F5 and Ctrl+Shift+R reload it and bypass the HTTP cache. Ctrl+L selects the current address. If the agent owns the visible tab, submitting an address opens it in a new user tab. Set `HYDRA_CEF_LAB_SMOKE_PAGE_SHORTCUTS=1` to test these keys with the Windows Browser keyboard smoke.

Loading a page does not request native keyboard focus. Native focus requests are accepted only for the displayed user-controlled tab. Hidden, background, agent-owned and private profile-data browsers cannot acquire native focus through CEF's focus callback.

Use the star or Ctrl+D to save or remove the HTTP(S) address in the tab under your control. **Bookmarks** shows the saved pages and their remove buttons. Opening a saved page uses the Browser panel's user navigation route and creates a new user tab when the selected tab belongs to the agent. Browser access rules still apply to requests from the agent. Set `HYDRA_CEF_LAB_SMOKE_BOOKMARKS=1` and run the Windows Browser smoke with `--smoke-browser --smoke-browser-keyboard` to test these controls.

Open **History** or **Downloads** from **Page actions** in the Browser panel. Ctrl+H and Ctrl+J open the same managers when the Browser owns keyboard focus. The managers use the same profile records as Settings. Reopening a visited address creates a user tab when the selected tab belongs to the agent. Removing a download entry preserves the file.

**Page actions** and the page context menu offer **Print** and **View page source** for the tab under your control. **Page actions → Save as PDF** asks where to save the current page and writes the PDF directly from CEF. Ctrl+P opens the Windows print dialog. Ctrl+U opens Chromium's source view in a separate tab, where Ctrl+F searches the markup. Opening an HTTP(S) address from a source view creates a new website tab. Set `HYDRA_CEF_LAB_SMOKE_DOCUMENT_TOOLS=1` with `--smoke-browser` to check Page actions and cancel the native print dialog even when it opens in the background. Set `HYDRA_CEF_LAB_SMOKE_SAVE_PDF=1` to also check direct PDF export, or `HYDRA_CEF_LAB_SMOKE_PRINT_PDF=1` to also print through **Microsoft Print to PDF**. Add `--smoke-browser-keyboard` to exercise the shortcuts and context menu.

On shutdown, CEF closes an identified Windows print selector owned by the Desktop window. That selector can still be closed if another application's print selector opens later. If Windows presents competing candidates before an association is established, the worker leaves those selectors alone and the supervisor can stop its own worker.

When Hydra exits during Print, the worker dismisses the selector if Windows exposes one new printer frame and one new modal proxy owned by the Hydra window that opened it. Set `HYDRA_CEF_LAB_SMOKE_SHUTDOWN_WITH_PRINT=selector` with the document-tools smoke to verify the Hydra Print command. Use `page-selector` to verify a page that calls `window.print()`.

With the print smoke enabled, set `HYDRA_CEF_LAB_SMOKE_SHUTDOWN_WITH_PRINT=1` to close Desktop while the Windows **Save Print Output As** dialog is open and verify normal worker exit.

The page context menu offers **Back**, **Forward**, and **Reload** for the displayed user tab, including on links inside iframes. It can open HTTP(S) links and images in new tabs or copy their addresses. **Save image as** uses the Browser download policy and configured destination. On selected page text, the menu can copy the selection or search Google in a new tab. Editable fields retain Chromium's editing menu. Set `HYDRA_CEF_LAB_SMOKE_CONTEXT_MENU=1` and run the Windows Browser smoke with `--smoke-browser --smoke-browser-keyboard` to keep the test window above other applications. The fixture selects **Copy** and checks the trusted Chromium copy event while canceling its clipboard write. Set `HYDRA_CEF_LAB_SMOKE_CONTEXT_COPY_RECEIPT=1` to include the synthetic link and image UTF-16 payloads in the smoke result for an isolated clipboard round trip. Set `HYDRA_CEF_LAB_SMOKE_CONTEXT_SEARCH=1` to send a synthetic query to Google and verify the new tab.

Use **Developer Tools** in **Page actions**, F12, or Ctrl+Shift+I to toggle the selected website's detached DevTools window. **Inspect** in the page context menu selects the element under the pointer in **Elements**, including in embedded frames. Assigning a tab to the browser agent closes that tab's DevTools window before the task starts. Set `HYDRA_CEF_LAB_SMOKE_DEVTOOLS=1` to test these commands with the Windows Browser keyboard smoke.

Right-click a website tab or press Shift+F10 on its tab button to open its actions. The menu can reload the tab, open a copy of its address in a new tab, mute or unmute audio, and close tabs to its right or all other tabs. Bulk close skips the agent's assigned tab. Ctrl+T and Ctrl+W open and close user tabs. While the website has keyboard focus, Ctrl+Tab and Ctrl+Shift+Tab cycle forward and backward, and Ctrl+1 through Ctrl+9 select by position. Viewing the agent's tab leaves its assignment in place. Closing the selected tab moves to the nearest user tab on the right, then on the left. If only the assigned tab remains, it stays visible and the agent keeps control. Set `HYDRA_CEF_LAB_SMOKE_TAB_MENU=1` to test the menu or `HYDRA_CEF_LAB_SMOKE_TAB_SHORTCUTS=1` to test tab switching with `--smoke-browser --smoke-browser-keyboard`.

Website tabs show the favicon supplied by Chromium. Bookmarks retain the icon captured when you save them. Opening a bookmark without an icon saves the PNG that Chromium obtains for its saved address. A page or bookmark with an unavailable icon uses a globe. Set `HYDRA_CEF_LAB_SMOKE_FAVICON=1` with `--smoke-browser` to check both surfaces.

Choose **Site information** next to the address field to see the visible tab's origin and main document connection. CEF reports an HTTPS connection only when the current navigation entry contains a TLS connection. The card closes when the displayed page changes. You can read it on the agent's tab while the task keeps control.

Set `HYDRA_CEF_LAB_SMOKE_TAB_MENU=1` to test the card against loopback pages. Also set `HYDRA_CEF_LAB_SMOKE_TLS_URL` to a reachable HTTPS page to exercise the encrypted connection label.

Each `browser_task` opens a fresh child session with its delegated goal, assigned tab, and scoped `browser_tab` tool. The child keeps its own observations and tool results. Recall can reuse revalidated evidence saved by earlier browser tasks in the same parent session. The parent receives the child's structured result and evidence.

The child captures text evidence with `browser_tab` using `operation: 'evidence'` and a region key from the current observation. Report `e…` IDs from evidence or recall in `evidenceIds` and screenshot receipts `s…` in `screenshotIds`. A focus change appears in the observation and does not invalidate evidence or recall for otherwise identical regions.

Scoped `observe` and `find` return `pending` without page content while the assigned document or requested iframe is loading, busy, or lacks usable accessibility content. A text wait ignores matches until its document is ready. Any pending observation or action check retires earlier refs. The next settled observation issues fresh refs.

Click, hover, type, and press results include an `action` receipt from the worker. Read the accompanying observation to verify the effect. If the post-action read fails, the result retains the receipt and returns `status: 'pending'` with `observationError`. Observe the assigned tab again before issuing another action. Use the live dialog ref if the result reports `action.dialogOpen`.

A changed observation issues current refs in the changed regions. Its optional `refUpdates` object maps an earlier ref to the current ref for a previously displayed control in an unchanged region. Use the replacement before acting. When `hasMore` is true, another `observe` can deliver regions, removals, or ref updates that reached the output limit. A region with `offset` continues that region's earlier text at the indicated entry. A region without `offset` replaces its earlier text. Use `find` or observe a named region when you need a narrower view.

The browser child uses the provider, model, and explicitly chosen reasoning effort of the request that delegated the task. To select another model from the same provider, set `HYDRA_CEF_LAB_MODEL` to its Hydra model ID before starting Desktop with `--cef-lab`. Desktop writes the value to the `browser-lab` plugin's `model` field. A different model uses its own reasoning default.

For a WSL Host, install a compatible Hydra CLI in the distro and select it from Desktop. The CEF preview loads its bundled Browser lab plugin with the same model, observation, and memory settings as a Native launch. The WSL Host stores sessions and `browser-memory.sqlite` under `~/.hydra/desktop-host-cef-lab`. Set `HYDRA_DESKTOP_CEF_LAB_WSL_HOME` to an absolute Linux path for a separate lab profile. The Windows CEF worker owns the Browser panel and its browser profile. If the WSL Host exits unexpectedly, Desktop removes the staged plugin and overlay for that launch through the selected distro.

For a private Linux process environment, set `HYDRA_DESKTOP_CEF_LAB_WSL_SCOPE` to a JSON object with exactly `distro`, `home`, and `tmpdir`. For example, `{"distro":"Ubuntu-22.04","home":"/tmp/cef-private/identity","tmpdir":"/tmp/cef-private/tmp"}`. Create and own these directories before launch, and install the intended CLI on the scoped HOME's `.local/bin` or `bin` path. Desktop passes HOME and TMPDIR directly through `/usr/bin/env` for both its runtime probe and the spawned Linux Host; `WSLENV` alone does not establish this HOME. Path translations use the same scope. This requires a Windows x64 CEF lab worker. Invalid fields, non-normalized or root paths, and another distro are refused before the affected command runs. The scope does not change system configuration, create a filesystem sandbox, or clean its directories. Without it, ordinary environment selection and launch arguments are unchanged. `HYDRA_DESKTOP_CEF_LAB_WSL_HOME` still controls the Host's data directory independently.

For a custom WSL lab overlay, set `HYDRA_DESKTOP_CEF_LAB_WSL_PATCH` to its absolute Linux path. It takes precedence over the bundled plugin and settings. Point its `browser-lab` entry at the built plugin's `file:///` URL and set `database` to an absolute Linux path.

With a WSL Host, provide absolute Linux paths for uploads and file drops, including paths under `/mnt/c`. Hydra shows the approved Linux paths in the delegating session. After approval, Desktop translates the paths for the Windows worker and checks that each file is still readable at its approved location.

Downloads can save to a Linux directory or a Windows-mounted directory. CEF writes to the configured location through Windows and the WSL Browser reply returns the completed path in Linux form. Desktop resolves Windows volume GUID aliases when configuring download directories.

To verify a packed Windows build, pass `--cef-browser-smoke` with the absolute path to the built lab worker. The check installs Hydra into a temporary prefix and exercises tab assignment and clean shutdown from the installed CLI.

Disposable Desktop smoke and fixture homes use a random `hcf-` directory under the system temporary directory. Windows CEF needs room for its nested CacheStorage index. An overlong temporary root fails before launch with instructions to shorten `TEMP` and `TMP`. The fixture profile remains available for inspection after the run.

```powershell
$cefWorker = (Resolve-Path '.hydra-build/cef-lab/debug/build/hydra_cef_worker.exe').Path
pnpm run release:verify-packed-install --family hydra --from dist/npm --desktop-smoke --cef-browser-smoke $cefWorker
```

CEF applies Browsing permissions to top-level links, form submissions, redirect destinations, popups, and Back and Forward between HTTP(S) origins. When Browsing is set to Ask, a scoped task asks before claiming the tab. Cross-origin requests that require approval ask separately in the delegating Hydra session. CEF holds the original network request while approval is pending. Back and Forward apply this decision before selecting a Chromium history entry, including cached entries. Changing the source page, blocking the target site, or taking over cancels the pending approval. An approved agent popup opens in a background tab and the agent retains its assigned tab. Set `HYDRA_CEF_LAB_SMOKE_NAVIGATION=1` for a Windows `--smoke-browser` run that checks these behaviors against loopback origins.

The standard `browser_tabs`, `browser_open_tab`, `browser_switch_tab`, and `browser_close_tab` tools manage CEF tabs by ID. An explicit open or select changes the standard agent's target. When the user is viewing a different tab from the agent, it stays selected. A denied new-tab navigation closes the failed tab and restores the prior agent target when available. The final tab stays open. A `browser_task` child stays on its assigned tab for the entire task.

`browser_navigate` reports `Opened the page.` with a snapshot of the destination tab. Use the reported tab ID when delegating to `browser_task`. After Browsing approval, the task releases the parent session's standard CEF connection before the child claims that tab. The tab and its document remain open.

Standard CEF snapshots compare settled accessibility controls in the assigned document. A compact action can report shown, hidden, expanded, collapsed, changed, and newly focused controls along with its structural diff. Reloading the same address starts a fresh snapshot. A truncated tree uses the full snapshot format with a truncation notice, and `browser_snapshot` can read a narrower target. Run `python packages/experimental/browser-lab/benchmark/compact_state_smoke.py` with the built Windows artifacts to check this through a scripted Hydra session.

CEF applies `browser-runtime.readinessTimeoutMs` when a standard read or PageAgent action waits for page readiness. The worker checks native loading, stable accessibility content, and busy document or live regions. An unchanged settled observation can return immediately. A dialog returns immediately for a decision. When the deadline expires, the worker returns live metadata with `settled: false` and clears the old action indexes. Takeover cancels the read. Run `python packages/experimental/browser-lab/benchmark/readiness_smoke.py` with the built Windows artifacts to exercise a delayed shell, a busy region, timeout, and takeover.

The Host's `browser-runtime.experimentalScriptExecution` config defaults to off. When enabled, `browser_execute_javascript` and `browser_evaluate` run in an isolated world with access to the page DOM. `browser_execute_page_javascript` runs with the page's own globals. All three use the standard agent's assigned HTTP(S) document and require its Browsing permission. Inputs and returned text are bounded. The function body receives `signal` for cooperative cancellation when the call is stopped, the user takes over, the document changes, or Browser settings block it. Browser task children use structured operations. For a local lab run, set `HYDRA_CEF_LAB_EXPERIMENTAL_SCRIPT_EXECUTION=1` before starting Desktop with `--cef-lab`.

The explicit `browser_page_agent_run`, `browser_page_agent_status`, and `browser_page_agent_stop` tools use the Rust PageAgent loop in the CEF worker. Each run stays on one tab in the owning Hydra session. PageAgent can follow an observed link, submit a native form, or click an observed control that initiates a main-document GET. It continues from a fresh snapshot of the authorized destination with new indexes. An unrelated document replacement ends the run. When an allowed dialog opens, the worker cancels the previous model call and offers a response tied to that dialog. The Host calls the session's selected model and records its input. A destination that requires approval prompts the owning chat and records the decision. Stop the task through its tool or the Browser panel to release the tab and cancel pending work.

An explicit PageAgent run keeps the provider, model, and reasoning effort from its starting Hydra request. A later model selection applies to the next run. Each PageAgent request records its pinned selection in the owning session.

The status lookup uses the active or latest matching task in the owning session. Omit `tab_id` to look up that session's task, or provide it to restrict the lookup to one tab. A completed result retains its tab ID when the user selects another tab or closes the task's tab.

PageAgent uses the compact observation on pages without an iframe. Selected options carry a `[selected]` marker in that observation. When an iframe is visible in the accessibility tree, a bounded snapshot includes permitted embedded documents. The same numeric indexes target observed iframe controls for clicking, typing, selecting options, and scrolling. Loading an iframe in the assigned document pauses the next observation until the Browser settles. A replaced iframe expires its controls. Run `python packages/experimental/browser-lab/benchmark/page_agent_smoke.py --frames-only` to verify nested iframe actions and tab isolation.

The active CEF connection applies Host Browsing and Downloads updates before later agent requests. The full PageAgent smoke covers a cross-origin iframe opened after changing Browsing from Ask to Allow.

PageAgent accepts a single `AgentOutput` tool call or a text reply consisting of a complete JSON object or JSON code block. A single `click_element_by_index` can also carry a positive integer directly, subject to the same current-observation checks as an object containing `index`. PageAgent executes no action from a malformed reply and requests one correction using a fresh observation of the assigned tab. A second malformed reply ends the run and releases the tab. Run `python packages/experimental/browser-lab/benchmark/page_agent_smoke.py` to exercise these replies with the built Windows artifacts.

Camera and microphone requests use the exact requesting HTTP(S) origin, including for an embedded frame. A stored rule applies immediately. An undecided site prompts in the visible Browser panel for a user tab or in the controlling Hydra session for an agent tab. **Allow once** covers the current request. **Always allow** and **Block** persist a combined camera and microphone rule for that origin. Switching away from a user tab, replacing the requesting frame, or taking over an agent tab cancels its pending request. A new block reloads documents that received access and waits for their replacement before reporting success. CEF denies display capture. Set `HYDRA_CEF_LAB_SMOKE_MEDIA=1` for the Windows smoke with synthetic camera and microphone devices.

When the Browser profile has no decision, a top-level site can ask for location or notifications in the visible user tab. An agent-controlled tab asks in the Hydra session that assigned it. **Allow this site** and **Block this site** save an exact-origin decision in Browser settings. **Dismiss** leaves the site setting as it is. Changing the selected tab or hiding its Browser panel withdraws a user prompt. Replacing the document, closing its tab, or changing who controls it also withdraws the prompt. Browser settings can grant, block, or reset either permission. Set `HYDRA_CEF_LAB_SMOKE_SITE_PERMISSIONS=1` for the Windows smoke with a synthetic location.

`browser_type`, `browser_select_option`, `browser_fill`, and `browser_fill_form` accept a numeric index from the main-document state, a ref from an explicit observation, an exact field name in the main document, or a unique CSS selector. Chain CSS selectors with ` >> ` to address an embedded form, for example `#payment >> #address >> input[name="city"]`. A batch in an iframe uses the authorized document and stops if that document is replaced. Same-origin frames inherit the page's browsing permission. Action on a cross-origin frame that is already loaded checks that origin separately. In an agent-controlled tab, new cross-origin iframes load when their site policy permits browsing without a prompt. A site block takes precedence. Set `HYDRA_CEF_LAB_SMOKE_FRAME_FORMS=1` for the Windows iframe smoke.

`browser_click` and `browser_hover` accept the same CSS chains, observed main-document refs, or exact control names. Cross-origin selectors check browsing permission at each iframe. Pointer actions accept a hit on the control or one of its descendants and check for a covered or replaced control before dispatch. `browser_scroll` and `browser_scroll_horizontally` accept the viewport or an observed scrollable element.

Agent pointer events use Chromium viewport coordinates in the assigned tab. The Windows pointer stays available while the user selects another tab. Right-click delivers the website event on the assigned tab while the native Browser menu remains closed. Set `HYDRA_CEF_LAB_SMOKE_AGENT_POINTER=1` with `--smoke-browser` to test this route.

A color strip at the top of the visible assigned page marks pending agent commands. Switching away or hiding the Browser panel hides the strip. Returning to the assigned tab restores it while a command remains pending. Completion, takeover, and tab closure clear it. The strip lives in the native Browser surface outside page content and browser screenshots.

When a targeted scroll reaches a container edge, CEF tries each enclosing scrollable region in the same document. With no target, CEF uses a scrollable viewport on the requested axis. If the viewport has no scroll range or locks scrolling, CEF uses the focused scrollable region or the first visible pane at least half the viewport size on that axis. The action reports the actual movement in CSS pixels or tells the agent when the selected region cannot move further. Set `HYDRA_CEF_LAB_SMOKE_SCROLL_ROUTING=1` or `HYDRA_CEF_LAB_SMOKE_SCROLL_PANES=1` with `--smoke-browser` to check targeted and untargeted scrolling.

`browser_press` and `browser_press_key` send keys and modifier chords to the focused main document. Named keys are case-insensitive and include legacy aliases such as `num7`, `numadd`, `Plus`, `PrintScreen`, and `MediaPlayPause`. Keypad events preserve their DOM location and insert text into focused inputs. To send keys inside an iframe, use its `browser_tab` view.

Use `browser_tab` with `operation: 'press'`, the key in `value`, and an optional current control `ref`. With a ref, CEF focuses that control in the assigned tab and verifies focus before sending the key. Pass an observed `frame` ID to target an iframe. Without a ref, the key goes to the current focus within the requested document.

`browser_click_at` uses CSS pixels in the assigned tab's viewport and supports left, middle, and right buttons with a click count from one to three. Coordinate hit tests follow the iframe under the pointer and can request approval for that origin. `browser_select_text` accepts the same element targets as click or a pair of viewport points in one document. It reports the actual selection. Password fields are excluded from readable text selection.

With `browser_tab`, use `operation: 'click'`, a current `ref`, and optional `button` and `clickCount` fields to click a control in the assigned page or an observed iframe. Buttons and click counts have the same options as `click_at`. CEF rechecks the control after moving its tab-local pointer and stops if the hover changed or covered the target.

`browser_resize` sets the assigned tab's emulated viewport in CSS pixels. Each dimension accepts integers from 1 to 8,192. The Browser panel keeps its size and the selected user tab. Releasing the assigned tab restores its native viewport and expires refs issued at the emulated size.

For responsive tasks, call `browser_tab` with `operation: 'resize'`, `width`, and `height`. Omit `frame`. The child receives an action receipt and a fresh observation at the requested size. Use the new refs and capture a fresh screenshot before using image coordinates. The assigned tab returns to its regular viewport on task completion or **Stop and take over**.

`browser_wait` counts time since the latest settled compact read of the assigned document. PageAgent's `wait` counts from its latest settled observation. A document without a qualifying observation uses the requested duration. `browser_wait_for` measures its deadline from the tool call and can check case-sensitive text in the assigned main document's settled accessibility data. Confirming that text disappeared requires a complete capture. Taking over or closing the assigned tab cancels the wait. Set `HYDRA_CEF_LAB_SMOKE_WAIT_TIMING=1` for the Windows timing smoke.

`browser_snapshot` can limit the tree to a ref or a unique CSS selector and a depth. With `boxes`, it includes element rectangles in the tab viewport's CSS pixels, including rectangles mapped from embedded renderers. `browser_find` returns matching nodes, their descendants, and the nearest enclosing iframe when applicable. It accepts case-insensitive text or an ECMAScript regular expression. Network URL filters use the same regex syntax. Each regex evaluation has a 500 ms deadline and can be cancelled on navigation, tab closure, or takeover.

CSS selectors resolve in the current document and may combine elements across its open shadow roots, such as `#address-editor #street`. Playwright extensions such as `:visible`, `:text-is("Save")`, `:text-matches("^Save", "i")`, and `:nth-match()` can narrow the match to one control. CSS regex filters use the same deadline-bound evaluator as `browser_find`. The same lookup resolves each segment of an iframe chain such as `#payment-panel iframe >> #street`, with origin checks at each iframe. Set `HYDRA_CEF_LAB_SMOKE_CSS_SELECTORS=1` or `HYDRA_CEF_LAB_SMOKE_CSS_PSEUDOS=1` with `--smoke-browser` to verify these selectors on Windows.

Automatic snapshots and searches inspect iframe documents available under the site's browsing policy and mark unavailable contents. An explicitly targeted CSS chain can request cross-origin approval. An iframe with an inherited origin, such as a same-origin `srcdoc`, uses its parent's authorization. Sandboxed frames with opaque origins appear as unavailable boundaries. Standard click, hover and form tools accept `e…` refs for the main document and `f…e…` refs for iframes from the latest explicit snapshot or search. Password values are redacted before rendering and searching.

The browser child uses `browser_tab` with `operation: 'fill'` and `fields: [{ ref, value }]`. To work in an iframe, call `inspect_frame` with its observed ref and pass the returned `frame` ID to later calls. Repeat inside that view for a nested iframe. Each child can open up to 16 views. View IDs and control refs expire when their document is replaced or the task loses the tab. Iframe views support focused observations, deltas, click, hover, drag, text input, key presses, scrolling, form fill, dialog replies, evidence and recall. Main-document actions omit `frame`.

For a native multi-select, use `{ ref, optionLabels: ['Copper', 'Tin'] }` in the same `fill` request. The array replaces the selected set and an empty array clears it. Each label must identify exactly one enabled option. CEF checks all labels before writing the field and verifies the resulting selection after notifying the page.

Use `browser_tab` with `operation: 'find'` and either a case-insensitive text `query` or an ECMAScript `regex`. The worker searches the assigned document and returns bounded matching accessibility nodes with nearby context and usable refs. To search an iframe, pass its observed `frame` ID. The results report `matches` and mark truncated scans or output. Click and hover can bring an observed control into view. Actions recheck refs within the current search. Call `observe` without a region to return to a general observation.

Use `browser_tab` with `operation: 'select_text'` and a control `ref` or a `selectionRef` returned by `find`. Pass the observed `frame` ID for iframe text. The child receives the selected text with recognized credentials redacted and a `truncated` flag when the response reaches its limit. CEF rejects replaced refs and keeps password fields unreadable. Text selection refs expire with the observation and only authorize selection.

Use `browser_tab` with `operation: 'drag'`, `ref` for the source control and `targetRef` for the destination. Both refs must come from the child's current observation of the same document. Pass its `frame` ID when dragging inside an iframe. The result includes the action receipt and page changes to verify the drop. HTML drag data stays in the assigned tab.

Use `browser_tab` with `operation: 'drop'` and the destination `ref`. Supply MIME types and text in `data`, or absolute local paths in `filePaths`. Pass `frame` for a MIME-only drop inside an observed iframe. A file drop targets the main document and uses the Browser Uploads policy in the delegating session. When approval is required, Hydra asks for each file before delivering any of them. Replacing the target or taking over invalidates the pending drop.

Use `browser_tab` with `operation: 'wait_for'` to wait for case-sensitive `text` to appear or `textGone` to disappear. When both are provided both must match. Pass the observed `frame` ID to wait inside an iframe. Use `seconds` alone for a timed pause, or add it to a condition to set a deadline of up to ten seconds. The action reports whether the condition matched. The accompanying delta may have no changed regions when the matching text already appeared in the previous observation. Confirming that text disappeared requires a complete accessibility snapshot. A dialog interrupts a text wait and returns its reference. Taking over the tab or closing it cancels the wait.

Use `browser_tab` with `operation: 'navigate'` and an absolute HTTP(S) `url` to open a page or an in-page anchor in the assigned tab. Omit `frame`. The result includes a navigation receipt and a bounded observation. Origin decisions, including redirect decisions, go to the session that delegated the task. The user can switch to another tab while the assigned tab waits for approval. Taking over cancels that approval.

Use `browser_tab` with `operation: 'scroll'` and `value` set to `up`, `down`, `left`, or `right`. Supply a positive `pixels` distance for horizontal scroll or precise vertical scroll. Without a vertical distance the worker scrolls approximately one viewport. Supply the current `ref` of a control to scroll its enclosing area or omit `ref` to use the document's default scroll region. Pass `frame` to scroll inside an observed iframe.

Use `browser_tab` with `operation: 'upload'`, the current file input `ref`, and the requested absolute local `filePath`. Pass the observed `frame` ID for an iframe input. Hydra applies Browser Uploads in the delegating session. Approval identifies the resolved file, the input's origin, the tab, and the iframe when present. CEF selects the file in that input and returns an action receipt with a bounded observation. Verify submission from the page. Takeover cancels pending approval, and replacing the input or iframe requires a fresh observation and approval.

Use `browser_tab` with `operation: 'download'` and the current `ref` of a download control. The action clicks the control in the assigned document and waits up to ten seconds for new download receipts. A `progressing` receipt can be read or waited on with `operation: 'downloads'` and its `downloadId`. A `completed` receipt confirms the save, and `path` gives its local destination when available. Downloads policy decisions use the delegating session. The task starts with the configured save directory and Save As preference. The Desktop retains download history, and `browser_tab` reads at most eight receipts from its current assignment.

Fill validates all refs before sending the batch, returns the action result with one post-action observation, and accepts up to 16 fields. Use option labels for native selects and `true` or `false` for checkboxes. A failed field or an opened page dialog stops the batch. Earlier edits stay in the page. Enter passwords manually when working with a scoped browser child. Set `HYDRA_CEF_LAB_SMOKE_FORMS=1` for the Windows form smoke.

The standard `browser_screenshot` and `browser_take_screenshot` tools capture a viewport, full document, or CSS-pixel crop from the visible agent tab. The capture expires when the tab, document, or visible viewport changes during capture. Both standard and scoped agent screenshots refuse a tab with a loaded frame whose origin has a Browser access block. This check covers the whole tab, including for a crop. Hydra saves the bounded PNG through its existing attachment or file output.

Use `browser_tab` with `operation: 'screenshot'` to capture the assigned tab while the user is viewing another tab. Select the viewport, `fullPage`, or a `clip` in viewport CSS pixels. The delegating session owns any Browsing approval. The child receives a small receipt with its screenshot ID, source, capture time, and dimensions. It can include up to four IDs in `screenshotIds` on completion. The parent tool result presents the saved PNG attachments and sends their receipts as text to the model.

Add `includeImage: true` to send a PNG to the child model for visual work. The configured child model must support image input. Use `operation: 'click_at'` with the latest `screenshotId` and the `x` and `y` positions in image pixels. To select text by image coordinates, use `operation: 'select_text'`, `screenshotId`, `startX`, `startY`, `endX`, and `endY`. Omit `ref` and `frame` for image selection. Both endpoints must be visible in the viewport and belong to the same document, which can be an authorized iframe. CEF rechecks the viewport, image pixels, and targets before dispatching tab-local pointer events. Sending a pointer action to CEF consumes its screenshot ID.

JavaScript alerts, confirmations, prompts, and leave-page confirmations belong to the tab that opened them. Select that tab to respond from the Browser panel. `browser_handle_dialog` and the scoped browser subagent can answer dialogs on their assigned tab while another tab is visible. The child receives a bounded message and an expiring dialog reference. Choosing to stay preserves the page and unsaved input. Read the retained page again to obtain fresh refs.

Set `HYDRA_CEF_LAB_SMOKE_DIALOGS=1` for a `--smoke-browser` run that exercises page dialogs through the private worker and the rendered Browser panel.

`browser_console_messages`, `browser_network_requests`, and `browser_network_request` read bounded DevTools diagnostics from the assigned tab. The browser subagent can read the same diagnostics through `browser_tab`. Capture starts when the agent claims the tab and ends on release. Requests and redirect hops have stable indexes within that assignment. Network reads expose retained headers and request or response bodies, with credential headers redacted. A body can expire from Chromium before its metadata does. Set `HYDRA_CEF_LAB_SMOKE_DIAGNOSTICS=1` for a Windows `--smoke-browser` run that exercises these reads and checks their tab and assignment scope.

Use `browser_tab` with `page_metrics` for the assigned tab's main document. The result contains viewport and scrollable document dimensions in CSS pixels, plus elapsed milliseconds from navigation start to the end of DOMContentLoaded and load. A milestone that has not occurred is null. The read does not take an accessibility snapshot. It fails if the document or tab assignment changes during the read.

Full CDP is available in **Settings > Browser > Developer mode**. Every approved raw command and event read targets the assigned HTTP(S) page. CEF invalidates the DevTools session on navigation, takeover, or revocation. The diagnostics smoke checks that a second tab and an expired approval stay out of reach. See the [CDP session decision](../../../.agents/notes/implemented/architecture/2026-12-06-cef-assigned-page-cdp.md).

The standard `browser_upload_file` tool selects an approved local file for an observed file input in the assigned tab's main HTTP(S) document. Hydra applies its upload policy before sending the path to CEF. Each approval applies once to the observed input, document and URL. Navigation or replacement of the input invalidates it. The page handles the selected file and any subsequent form submission.

Set `HYDRA_CEF_LAB_SMOKE_UPLOADS=1` for a `--smoke-browser` run that checks delivery of a local fixture file and rejects expired approvals.

The visible user-controlled tab opens a Windows picker for single files, multiple files, and folders. Chromium shows its folder upload confirmation after a directory is picked. The worker checks that the same page and tab still own the selection before delivering paths to Chromium. The picker runs on a separate thread so the agent can continue using its assigned tab. Set `HYDRA_CEF_LAB_SMOKE_FILE_PICKER=1` and run the lab with `--smoke-browser` to exercise the Windows picker. The smoke opens the fixture control through Chromium and answers the real dialog with temporary files.

Windows file drops are admitted when the drag enters the visible user-controlled HTTP(S) tab. Websites can receive one or more files through a file input or their own drop handler. The same tab accepts manual drops after **Stop and take over** returns it to the user. Set `HYDRA_CEF_LAB_SMOKE_OS_DROP=1` and use `--smoke-browser --smoke-browser-keyboard` to verify the Windows OLE path with temporary files.

`browser_drag` dispatches a Chromium pointer gesture between two observed controls in the assigned tab. `browser_drop` drops MIME-typed text or approved local files onto an observed control in the assigned tab's main document. A file-drop approval binds the page and destination control. CEF checks the control again during the drop and aborts if the page or control changes. Set `HYDRA_CEF_LAB_SMOKE_DROP=1` for the Windows gesture smoke.

CEF applies the Browser download policy before choosing a save path for HTTP(S) attachments and files generated by a page. An agent download that requires approval sends the filename and origin to Hydra. For `data:` and same-origin `blob:` downloads, the approval and Downloads list use the initiating page's origin. Navigation, takeover, or switching the policy to Block cancels a pending approval. Downloads use the configured directory or the Windows Downloads folder and choose a free filename. Save As opens in the Desktop window and keeps the download tied to its originating tab. Downloads opens a completed file with its Windows file association and removes entries without deleting their files.

Set `HYDRA_CEF_LAB_SMOKE_DOWNLOADS=1` for a `--smoke-browser` run that exercises pending, approved, and cancelled downloads and the Downloads list.

Set `HYDRA_CEF_LAB_SMOKE_SAVE_AS=1` for a Windows `--smoke-browser` run that cancels a native Save As dialog and then saves under a different name. Also set `HYDRA_CEF_LAB_SMOKE_OPEN_DOWNLOAD=1` to verify the saved fixture in its associated editor.

With the Save As smoke enabled, set `HYDRA_CEF_LAB_SMOKE_SHUTDOWN_WITH_SAVE_AS=1` to leave the dialog open through Desktop shutdown. The smoke requires a normal worker exit, a cancelled download record, and an empty destination.

Set `HYDRA_CEF_LAB_SMOKE_TAKEOVER_WITH_SAVE_AS=1` with the Save As smoke to issue **Stop and take over** while the agent's save dialog is open. The smoke verifies cancellation, user control of the released tab, and a successful save by the next agent on the same worker.

In **Settings → Browser → Download history**, **Show in folder** selects the completed file in Windows File Explorer. Set `HYDRA_CEF_LAB_SMOKE_DOWNLOADS=1` and `HYDRA_CEF_LAB_SMOKE_REVEAL_DOWNLOAD=1` with `--smoke-browser` to verify the selection using a temporary folder.

## Data

Run `node packages/experimental/browser-lab/import-profile.mjs <absolute-electron-profile> [absolute-cef-profile]` to import compatible HTTP(S) history, site rules, bookmarks, and download records. The source command defaults to the Native lab profile under `desktop-cef-lab/native`. In an installed bundle, run `node native-profile-import.cjs <absolute-electron-profile> <absolute-cef-profile>` from the `@hydraharness/harness-desktop` package. For a WSL Host, use its Windows-side CEF profile directory, such as `desktop-cef-lab/wsl%3AKali` under the lab home. The importer removes fragments from history addresses and collapses consecutive visits that become the same address. Bookmarks keep their full addresses.

To merge into a CEF profile previously used or imported, close that Desktop and append `--merge-existing`. The next CEF Desktop Host startup applies the staged snapshot before loading the profile. Existing CEF records and site rules take precedence. The once-only download import also runs when an older migration already transferred browsing history. It preserves file paths on local drives and WSL shares for completed downloads, retains other compatible records as history, and treats unfinished transfers as interrupted. The migration leaves the original ledger and downloaded files intact. Sign in manually in CEF.

The bookmark importer preserves small inline PNG favicons. Imported bookmarks whose icon was a website URL use the globe.

CEF records visited HTTP(S) pages and in-page navigation in the profile history. Stored URLs omit fragments. Settings can remove entries or clear history. The standard history-search tool uses Hydra's browsing and history-access approvals.

**Clear Browser data** in Settings applies to the CEF profile. **Site data** clears cookies, local storage, IndexedDB, site file systems, and service worker registrations. Chromium cancels Background Fetch jobs for the deleted registrations, including jobs from closed tabs. **Cache** clears the HTTP cache and Cache Storage. **History** clears the Browser ledger and each open tab's Back and Forward history. **Downloads** clears download records and preserves the files. **All** combines those scopes and clears Chromium's form history. Hydra site rules remain in the profile. Set `HYDRA_CEF_LAB_SMOKE_PROFILE_DATA=1` for a Windows smoke with synthetic site data and a streaming Background Fetch fixture.

Manage saved logins and contacts in Browser settings. The CEF profile stores both in a separate vault protected by Windows DPAPI for the current user. Open the page context menu to fill a login for the exact site or confirm sharing a contact with that site. Only the visible user-controlled tab's main document can receive Autofill. Set `HYDRA_CEF_LAB_SMOKE_AUTOFILL=1` for the Windows Browser smoke with fixture credentials.

`node packages/experimental/browser-lab/forget-site.mjs <absolute-workspace> <site-url>` removes retained evidence for the site's origin across all sessions in the workspace. Use `--session <id> <site-url>` for a single chat, including a standalone chat. In the Windows preview, run the script in `node_modules/@hydraharness/harness/packages/experimental/browser-lab`. The command reports the number of records removed. To use a custom database or the WSL Host database, run the command from the environment that owns the file with `--database <absolute-path>` and the workspace path from that environment.

Memory stores bounded excerpts and action labels from successful tasks after a final live fingerprint check. A fresh observation supplies the references for any new action. Evidence stored without a session ID remains eligible for site deletion only.

## BrowserGym

Install `benchmark/requirements.txt` in a Python 3.10 environment. Use a MiniWoB++ checkout at `7fd85d71a4b60325c6585396ec4f48377d049838`. The benchmark serves fixtures on loopback and invokes each task's `setup` and `validate` against the actual Desktop Browser tab. The built-in driver uses an isolated Hydra home per variant and a fresh parent session for each MiniWoB episode. Each recall fixture seed uses a separate parent session for its initial visit and follow-ups. The driver attributes tokens and page reads to the current visit and its new children.

```powershell
python packages/experimental/browser-lab/benchmark/bench.py --miniwob <checkout> --output <pilot.jsonl> --smoke
python packages/experimental/browser-lab/benchmark/bench.py --miniwob <checkout> --output <agent-pilot.jsonl> --agent-smoke
python packages/experimental/browser-lab/benchmark/bench.py --miniwob <checkout> --output <measured.jsonl> --model <provider:model>
python packages/experimental/browser-lab/benchmark/report.py <measured.jsonl>
```

The measured run uses the credentials available to the isolated Host. BrowserGym scores actual page state. CEF uses the visible Electron page viewport from the paired episode. The experiment allows agent browsing on the owned fixture site and blocks file transfers. The report sums provider-reported input tokens by agent, counts model tool requests that read or interact with the page, and includes failed and timed-out episodes in latency and completion. A scripted pilot or incomplete token accounting cannot pass the performance gate. The report compares 40 MiniWoB episodes per backend and separately compares CEF delta with memory enabled and disabled on five seeds each for a cold session, an unchanged return visit, and a changed return visit.

## Session isolation and approval checks

Run `python packages/experimental/browser-lab/benchmark/context_smoke.py` and `python packages/experimental/browser-lab/benchmark/approval_smoke.py` from the checkout with the lab's Python environment and built Windows artifacts. Both exercise the actual Browser panel with loopback pages and a local scripted provider. The context check sends two sessions through the same tab and iframe and verifies that only the session that saved evidence can recall it. The approval check verifies that only the delegating session can answer, that takeover or a process failure withdraws the pending request, and that a fresh task works after a worker or renderer failure.

Run `python packages/experimental/browser-lab/benchmark/scoped_readiness_smoke.py` to check page and cross-origin iframe updates. It verifies text waits beyond the preview, pending reads, expired refs, and actions on the assigned tab while another tab is selected.

Run `python packages/experimental/browser-lab/benchmark/pointer_ref_smoke.py` to verify right, middle, and double clicks on observed controls. It checks ref updates across status deltas, hover replacement, tab isolation, and the Windows pointer while the child acts.

Run `python packages/experimental/browser-lab/benchmark/vision_smoke.py` to exercise child PNG input, a canvas click, and selection from a cropped image of an iframe. It checks stale images, input token reuse, and ranges that cross documents.

Run `python packages/experimental/browser-lab/benchmark/find_smoke.py` to exercise scoped search and selection on a background page and a cross-origin iframe. It checks offscreen clicks, replaced refs, reverified recall, text beyond the accessibility preview, and password redaction.

Run `python packages/experimental/browser-lab/benchmark/viewport_smoke.py` to exercise responsive layout changes on an assigned background tab. It checks the screenshot dimensions, expired input refs, the visible user tab's dimensions, and viewport restoration on completion and takeover.

Run `python packages/experimental/browser-lab/benchmark/drop_smoke.py` to exercise MIME drops in a cross-origin iframe and approved file drops in the assigned background tab. It checks individual approvals, the delivered file bytes, target replacement, and takeover.

Run `python packages/experimental/browser-lab/benchmark/key_smoke.py` to exercise ref-targeted keys in the assigned background tab and a cross-origin iframe. It covers focus redirection, stale refs, and a return from iframe focus to a main-document control.

Run `python packages/experimental/browser-lab/benchmark/frame_upload_smoke.py` to exercise uploads in a cross-origin iframe and an inline frame with an inherited origin. It checks the approval destination, actual file contents, input and iframe replacement, and takeover.

Run `python packages/experimental/browser-lab/benchmark/wsl_transfer_smoke.py --archive <current-bundled-cli-tarball> --distro <distro>` to exercise the installed WSL Host. The fixture installs the same CLI archive in temporary Windows and WSL prefixes and starts the packaged Rust shell with the automatic Browser lab overlay. It verifies a live Browsing policy update, PageAgent model routing, refreshed delta refs, uploads, mixed file drops, and download receipts for Linux, mounted Windows, and Windows volume paths. After the Linux download, it checks that the CEF Network Service runs in an AppContainer with a Low or lower integrity token and belongs to a Windows Job Object. On exit, it checks that the Host removes the staged overlay. Add `--downloads-only` to run the download cases.

The Host allows four seconds for the worker to close its browsers and leave the CEF message loop. Once the worker reports that it has entered CEF shutdown, the Host allows it up to ten seconds total from the shutdown request. The Desktop pumps window messages while the Host waits. A worker still running at its deadline is forcibly terminated and the Desktop reports the failed shutdown.

The CEF browser process binds itself to a private Windows Job Object before starting Chromium. Its helpers inherit the job and are terminated if the browser process crashes. The approval smoke checks renderer job membership, restricted tokens, and Low or Untrusted integrity. It holds Windows process handles through renderer failure, worker failure, and normal shutdown to verify the observed processes have exited.

After renderer failure, the current Browser task releases its tab. A subsequent `browser_navigate` on that tab starts the replacement renderer in the same worker. The worker restores the viewport and starts diagnostics when the main document begins loading.

The Windows `--smoke-browser` result includes the actual WebView2 scale before and after Desktop Zoom In. It checks the native Browser panel's physical dimensions against the renderer bounds after zoom and reset. Set `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--force-device-scale-factor=1.5` for a test run at 150 percent.

## Model Experience

### Browser task results

#### What the model sees

`browser_task` returns the assigned tab ID, task status, summary, and bounded evidence citations to the parent. Each delegation starts a fresh child conversation with the literal goal and tab ID. The child uses the browser persona and scoped tool results. Hydra excludes workspace instructions, dynamic runtime context, and inline session reference expansion from the child conversation. Iframe evidence uses the embedded document URL. An explicit `recall` revalidates evidence from earlier tasks in the same delegating Hydra session, workspace, profile, and site. When a saved search still finds the changed region, `recall` returns current evidence marked `refreshed` and discards the old excerpt and action steps. Reporting the new evidence ID in a completed task saves the replacement after a final live check.

#### Token effect

Delta mode sends a bounded initial observation and then sends relevant changes. Recall checks up to three matching records and repeats each retained source search at most once in the current document. To verify records without a retained source query, repeat the search that supplied the evidence. A console or network read returns up to 8,000 characters of diagnostic text to the child without taking an accessibility observation. The child observations stay in the child transcript.

#### KV Cache effect

Tool results append to the receiving session. The parent and browser subagent have separate request prefixes.

## Known Limitations and Deferred Work

- The CEF worker runs on Windows x64. Packed installs load the privately built worker and lab plugin when CEF is selected.
- The profile data helper uses Chromium's unpacked extension loader, which takes a comma-separated path list. Its build directory must have a comma-free path.
- CEF remains a preview until a model-driven comparison shows at least 20% fewer total input tokens and 10% lower median time than the recorded Electron baseline, with a completion loss of at most five percentage points. The retired Electron runtime is not a launch option in this workspace.
