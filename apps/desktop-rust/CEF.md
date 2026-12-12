# Native CEF package for Windows x64

The native CEF evaluation package runs the Rust Desktop and Rust Host with a separate CEF worker for Agent tabs. The main application window and manual tabs use WebView2. Windows x64 and the WebView2 Runtime are required. Node.js is used when assembling the package. Launching the package uses the paired Rust executables and CEF runtime.

The Host exposes Browser tools through a supervised Desktop connection. The HTTP tests exercise the pipe protocol with a local peer on every CI platform. The packaged worker checks use Windows x64.

## Run an extracted package

Keep `native`, `cef` and `Launch-Hydra-CEF.ps1` together. Run the launcher with PowerShell 7. Its default profile is `%USERPROFILE%/.hydra/native-cef`. An explicit absolute `HYDRA_HOME` takes precedence. Use `-ProfileDirectory` to select another absolute directory. Configure model settings in the selected profile.

```powershell
./Launch-Hydra-CEF.ps1 -ProfileDirectory E:/Hydra-Profiles/native-cef
```

The launcher sets `HYDRA_RUST_CEF_WORKER` to the packaged worker and waits for Desktop to exit. `-Smoke` checks Desktop and Host startup and shutdown. Browser tool execution needs a separate Agent Browser check. Temporary files use the launch environment's `TEMP` and `TMP`.

## Agent Browser settings

The existing `browser-electron` namespace controls both Windows backends. A CEF connection offers the 15 shared tools and 26 additional names, including aliases. Snapshots accept `target`, `depth` and `boxes`. Screenshots accept `full_page` or a CSS-pixel `clip`. For console and network results, a plain `filename` saves private text. Chromium can evict a response body.

The `browserPermissions` fields `browsing`, `uploads` and `downloads` and the separate `historyAccessPolicy` accept `allow`, `ask` or `block`. Uploads use immutable copies of regular files in the conversation's registered workspace. The defaults for `browserUploadMaxFiles`, `browserUploadMaxFileBytes` and `browserUploadMaxTotalBytes` are 16, 67108864 and 134217728. Downloads stay in the conversation's private CEF directory. This backend ignores `downloadDirectory` and `askWhereToSave`. Each profile retains up to 1,000 visits and 500 download records. History search returns up to 20 matches.

PageAgent uses the selected model for its own calls. Poll `browser_page_agent_status` in the active turn or use `browser_page_agent_stop` before operating the page directly. Closing the turn revokes access to its model. Set `browserLabEnabled` to true in a preset with Browser and Subagents to offer `browser_task`. Navigate first. Only the assigned child can call `browser_tab`. Its final report can cite evidence checked against the page.

Debugging starts disabled. Set `experimentalScriptExecution` for the three script names. The two Chrome DevTools Protocol tools require both `fullCdpAccessAllowed` and `fullCdpAccess`. Close the Browser and reopen it after enabling these settings. The process environment can disable either feature with `HYDRA_CEF_ALLOW_SCRIPT_EXECUTION=0` or `HYDRA_CEF_ALLOW_FULL_CDP=0`. Every operation requires a separate user approval for the bound page, even when normal browsing is allowed. Keep these options disabled for routine sessions.

## Packaging reference

From a checkout, supply matching Windows x64 Desktop and Host binaries, an assembled native frontend and one complete CEF runtime directory. The CEF directory must contain `LICENSE-CEF.txt`, `CREDITS.html`, `archive.json`, the worker pair, Chromium libraries, `locales` and `profile-data`. The packer copies an explicit runtime list and rejects linked inputs. Its destination must be absent and its parent must exist. Failure removes its own staging directory and leaves an existing destination untouched.

```powershell
./apps/desktop-rust/package-cef-native.ps1 -DesktopExecutable E:/build/release/hydra-desktop-rust.exe -HostExecutable E:/build/release/hydra-host-rust.exe -FrontendDirectory E:/staged-web -CefRuntimeDirectory E:/build/cef-runtime -Destination E:/packages/native-cef
```

The output contains `native/hydra-desktop-rust.exe`, `native/hydra-host-rust.exe`, `native/web-dist`, `native/hydra-native.json` and native notices. `cef/hydra_cef_worker.exe` and its adjacent CEF assets form the browser runtime. Root license files accompany both components. The [native package assembler](package-native.mjs) validates frontend bundle revisions and the paired executable names. The [native Desktop guide](README.md) owns frontend assembly and native builds.

This package is separate from the [Node CEF preview](../../packages/experimental/browser-lab/README.md). Runtime capability support follows the Rust Host and CEF adapter. Advanced CEF tools need verification through that adapter before being treated as available.

## Continuous integration

Run [CI](../../.github/workflows/ci.yml) manually to check the entire package. The [Desktop matrix](../../.github/workflows/desktop-rust.yml) and [Windows CEF preview](../../.github/workflows/browser-cef.yml) build in parallel. The Windows x64 package job takes the extracted native archive and sandboxed worker from that run. The [verification script](tests/ci-cef-package.ps1) checks assembly, launcher shutdown, Host isolation and the core, extended, advanced, connected, lab and debug scenarios. It uses a local model fixture and temporary profiles.

Find individual results and the summary in `native-cef-windows-x64-receipts`. The legacy preview writes `cef-windows-x64-receipts` separately. A successful native package check publishes `hydra-native-cef-windows-x64-evaluation` for seven days. Check the aggregate verdict before relying on other jobs in the run.
