# Use the desktop app

Hydra Desktop opens the conversation and workspace Web UI in a native Rust/Tauri window. It uses the same Node.js Host and Hydra home as the Web UI.

## Build and launch

Install Node.js **22.19 or later in the 22.x line, or 24 and newer**, stable Rust, Git, pnpm, and the [Tauri system prerequisites](https://v2.tauri.app/start/prerequisites/) for Linux, Windows or macOS. Before installing, run `export ELECTRON_SKIP_BINARY_DOWNLOAD=1` in a POSIX shell or `$env:ELECTRON_SKIP_BINARY_DOWNLOAD = '1'` in PowerShell. Run in a graphical session:

```sh
pnpm install --frozen-lockfile
pnpm run build
pnpm run desktop:build
pnpm run desktop
```

The Rust executable is distributed separately from the npm CLI. The [Rust Desktop workflow](../../../.github/workflows/desktop-rust.yml) builds archives for Linux, Windows and macOS on x64 and ARM64. Extract the archive for your OS and CPU. Put `hydra-desktop-rust` (`hydra-desktop-rust.exe` on Windows) on PATH or set `HYDRA_DESKTOP_RUST_BIN` to its absolute path. Start it with `hydra desktop`. See the [Rust Desktop reference](../../../apps/desktop-rust/README.md) for runtime requirements.

On Windows, run `hydra desktop --install-shortcut` to add **Hydra Harness (Rust)** to your Desktop and Start Menu and enable Windows notifications for the app.

Run `hydra desktop --wsl "Ubuntu-24.04"` on Windows to open Desktop with the Host in a named WSL distro. Select workspaces by their Linux paths. Terminal starts the distro user's shell. The WSL session uses `~/.hydra/desktop-host` inside the distro. See the [desktop requirements](../../../apps/desktop-rust/README.md#build-and-run).

To keep an environment as the default on Windows, select it in **Settings → General → Agent environment**, then close and reopen Hydra. Use `hydra desktop --native` for one Windows-native launch if a saved WSL distro is unavailable.

## Start a task

Open **Settings → Models** and configure a provider. Use **File → Open Folder…** or **Ctrl+O** (**Cmd+O** on macOS) to open a workspace folder and start a session. See the [Web UI quickstart](./index.md) and the [model guide](./providers.md). The **View** menu provides reload, zoom and actual size.

On Linux, use **Ctrl+N** to start a chat, **Ctrl+B** to toggle the sidebar, and **Ctrl+J** to toggle the bottom panel. Press **F11** to enter or leave fullscreen. **Edit → Settings…** also opens with **Ctrl+,**. **View** opens Files, Browser or Terminal. Terminal follows your configured panel location.

The main window offers bottom and right terminal panels. **Open in new window** opens a session in its own window. The host uses `$HYDRA_HOME` (or `~/.hydra`) for existing sessions. See the [migration status](../../../apps/desktop-rust/README.md#migration-status) for native integrations.

On Linux, **File → Quit Hydra** and **Ctrl+Q** request close in every Hydra window. With **Confirm before closing a window** set to **Always**, each window asks for confirmation. **Shortcut only** asks when you use the keyboard. Choose **Cancel** to keep that window and its terminals open.

The sign-in link in **Settings → Accounts** opens in your system browser. On Windows and macOS, external web links in Hydra also open there.

On Linux, **Ctrl+Shift+B** opens the embedded Browser. In **Settings → Browser**, choose where to open web links and local development links. Both default to a new tab in Hydra. Entering an address in the Browser address bar uses the selected tab. Hydra stores embedded browser site data in its own WebKit profile.

In **Settings → Browser → Downloads**, set whether downloads are allowed, require approval, or are blocked. Use **Location** to set the default folder or turn on **Ask where to save downloads** to choose a location each time. Use **Download history → Manage** to search entries, open completed files or remove history entries. This includes download records imported from the Electron desktop during your first use of download history on Linux.

In **Settings → Browser → General**, use **Uploads** to allow websites to open the local file picker, require approval each time, or block the picker.

In **Settings → Browser → General**, use **Browsing history → Manage** to find, reopen, or remove saved visits, including visits imported from Electron. **Clear saved browsing history** clears the shared list. Open tabs keep their Back and Forward entries.

Under **Data to clear**, choose cached files, site data, either history, or all saved browsing data. Select **Clear browsing data** and confirm the choice. Clearing site data can sign you out of sites. Downloaded files stay on disk.

Use the star in the Browser toolbar or press **Ctrl+D** to save or remove the active page. The bookmarks bar opens saved pages in the active tab, including bookmarks imported from Electron. Bookmarks remain available when you clear browsing data.

Press **Ctrl+F** in the Browser to find text in the active page. Use **Enter** and **Shift+Enter** to move between results, and **Esc** to close the search.

Use **Ctrl+=**, **Ctrl+-** or **Ctrl+0** in the Browser to zoom in, zoom out or reset page zoom. The address bar provides the same controls. Hydra remembers your page zoom for each site. Use the speaker button on a tab to mute or unmute it.

## Troubleshooting

- **Could not start Rust Desktop:** build the native executable or put it on PATH. Reinstalling the npm CLI by itself does not install the native executable.
- **Hydra CLI not built:** run `pnpm run build` before starting the native app from source.
- **No display:** run the desktop app from your graphical session, or use the [Web UI](./index.md) as a separate mode.
