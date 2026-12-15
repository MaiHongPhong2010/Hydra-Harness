# Build and verify the CEF integration shell

This private shell exercises the Node Host and sandboxed CEF worker. The application and its packaging live in [native Desktop](../../../../../apps/desktop/README.md).

From the repository root, build the Host and renderer with `pnpm run build`, then build the fixture with `cargo build --release --locked --manifest-path packages/experimental/browser-lab/cef-shell/native/Cargo.toml --target-dir .hydra-build/cef-shell`. Windows x64 requires the MSVC C++ toolchain and WebView2 Runtime. The executable is `.hydra-build/cef-shell/release/hydra-cef-fixture.exe`.

Launch from the checkout root with `--cef-lab --smoke-browser`, or use the explicit Node, CLI entry, Host script and worker arguments in the [Windows CEF workflow](../../../../../.github/workflows/browser-cef.yml). The shell requires `--cef-lab` or `HYDRA_DESKTOP_CEF_LAB_WORKER`. It does not install application shortcuts. `--smoke-browser-keyboard` additionally opens a foreground fixture window and sends directed keyboard input.

## CEF worker temporary files

The Windows CEF Host uses the matching native Desktop executable as a hidden supervisor. Each worker receives a private `hct-` child of the effective Windows TEMP directory. The Host environment, persistent Browser profile and spill-file storage keep their own locations. Explicit TEMP/TMP selection and the disposable-profile path-length check remain in effect. The supervisor retains the direct worker's process handle, waits for it to exit, verifies its membership in the outer Job and requires the Job's complete active process count to reach zero before cleanup. Unproven membership fails shutdown and retains the private child. Cleanup retries transient Windows sharing violations within the shutdown deadline. The supervisor verifies the directory's volume and file ID when it acquires delete access, removes directory links without following them, and deletes the root through its verified handle. If the verified root contains a Chromium component download directory after worker exit, the supervisor releases the matching Windows BITS transfers before removing it.

The four-second worker grace, ten-second CEF-shutdown grace and one-second forced-exit wait remain unchanged. Forced termination, failed Job accounting or failed temporary-file removal fail shutdown. A hard-killed supervisor can retain its private directory for diagnosis; it never scans or cleans the surrounding TEMP directory. Standalone worker fixtures keep their direct-launch lifecycle unless launched by the supervisor.

## CEF download volume paths

The Windows Host resolves a configured volume GUID root through the local Rust Desktop before sending download settings to CEF. Rust canonicalizes only that root and checks the resulting DOS mount path against the original volume GUID. The Host appends the unchanged destination suffix without opening or creating it. A missing destination is valid; an unresolved volume, changed mount identity or suffix whose DOS spelling changes its meaning fails configuration. This conversion does not grant a download approval or choose another directory. Completed Windows paths retain the existing WSL reply translation.

## Verify CEF permission policy on a private desktop

On Windows x64 with Python 3.11 or newer, Node.js 24, WebView2 and a normally built sandboxed CEF worker, run the policy fixture from the repository root. Set the five executable/module variables to absolute paths for one compatible CEF fixture and built CLI, its Host script, Node.js and the CEF worker. The Host must include `HYDRA_CEF_LAB_SMOKE_SITE_PERMISSION_POLICY`; an older installation requires a separate test Host overlay with its installed dependencies.

```powershell
python packages/experimental/browser-lab/tests/cef-desktop-site-permissions.py --desktop $desktopExe --entry $cliEntry --host $hostScript --node $nodeExe --worker $workerExe --temporary-root D:/hcf9tmp
```

The temporary root must already exist. Add `--probe-only` to verify the suspended process launch, owned Job Object and benign Python-to-Node child desktop inheritance before running Desktop. The full fixture uses a disposable Hydra home and an unswitched private Windows desktop. It mediates approvals on one assigned tab, checks exact-origin isolation, reads the Host's persisted permission file, exercises takeover and stale replies, and starts Desktop again to verify restoration. Each phase requires normal Host exit and an empty Job before cleanup. The JSON receipt identifies the binaries, Host scripts, private windows and process cleanup.

Site location ALLOW is verified independently in both CEF setting formats. The fixture queries Windows location capability in the worker and requires the page state dictated by the pinned Chromium version: granted, prompt or denied ([decision](../../../../../.agents/notes/implemented/testing/2026-12-12-cef-site-permission-system-overlay.md)). Unknown capability results and diagnostic failures fail the fixture. No Windows consent is requested or changed. Location requests are refused and the page blocks notification construction. The fixture sends no global input and does not certify physical keyboard routing, delivered locations or Windows toast presentation.

## Verify assigned CEF tab input on a private desktop

Use the same executable variables, prerequisites, disposable temporary root and `--probe-only` option. The Host must include the `HYDRA_CEF_LAB_SMOKE_AGENT_INPUT` selector and its `native-browser-agent-pointer.cjs` helper. An older installation requires an identified test Host overlay; keep its CLI dependencies and production Browser bridge unchanged.

```powershell
python packages/experimental/browser-lab/tests/cef-desktop-agent-input.py --desktop $desktopExe --entry $cliEntry --host $hostScript --node $nodeExe --worker $workerExe --temporary-root D:/hcf9tmp
```

The fixture pins agent tab A, selects user tab B, and sends hover, click, text insertion, Backspace and text selection through the real scoped browser controller. Owned loopback pages publish bounded native-event receipts. The selected tab must receive no input. A visible assigned-tab right-click exercises context-menu suppression. Takeover must cancel an outstanding conditional wait and revoke the old client. The page's already-started fetch must close without finishing and report a fetch error. A new heartbeat after confirmed takeover releases an authored page condition, which a fresh client observes while the old wait remains rejected. This checks a new page condition after revocation, rather than delivery of an old approval. The fresh client must reject the old observed index before editing the same page with a fresh target. The receipt contains tab inventories, page events, selection text and actual rejection messages, plus the shared launcher's process, HWND, EOF and cleanup evidence.

This fixture sends no Windows input or clipboard operations. Its `agent-input` URL selects the packaged Desktop's generic browser smoke path. The interactive `agent-pointer` path also calls `GetCursorPos`, which Windows denies from a desktop that does not receive input; that separate path retains its OS-pointer comparison. The private fixture does not certify OS pointer coordinates, physical hardware input, user-desktop foreground behavior, the browser subagent model loop or a visible virtual-cursor indicator. Syntax and receipt-validation checks alone do not certify its live Desktop scenario.

## Verify the native CEF pointer indicator

Use the same executable variables and private-desktop prerequisites with a rebuilt worker containing the native indicator. The test Host must include the pointer inspection hooks in the agent-input smoke; use an identified overlay for older packages.

```powershell
python packages/experimental/browser-lab/tests/cef-desktop-pointer-indicator.py --desktop $desktopExe --entry $cliEntry --host $hostScript --node $nodeExe --worker $workerExe --temporary-root D:/hcf9tmp
```

This extends the real assigned-tab fixture. A private helper verifies its inherited desktop before inspecting the worker's HWNDs. It checks the indicator's parent, layered/disabled/transparent/no-activate styles, native rectangle, hit-test response and focused/active/captured HWNDs. The indicator must appear only above the assigned selected viewport after fresh input, disappear on a personal tab, takeover, navigation and close, and return only after the next owner's fresh input. The authored page records trusted input independently. Repeated stable page DOM, AX and CDP PNG hashes must match before and after presentation. Native hit-test queries and directed-message primitives do not certify physical hardware routing; the `RealChildWindowFromPoint` limitation remains recorded.
