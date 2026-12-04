# Build and verify the Rust Desktop shell

Build the Web Host and renderer from the repository root with `pnpm run build`. On Windows, open a Visual Studio Developer PowerShell with the C++ toolchain and WebView2 Runtime available.

```powershell
pnpm --filter @hydraharness/harness-desktop run native:build
pnpm hydra desktop
```

The Windows x64 launcher selects the Rust executable. The shell runs the installed Node CLI's Web Host on an ephemeral loopback port and loads it in WebView2. The bridge scopes terminal operations and their events to the originating window. The controlled browser runs in a separate Electron process attached to the Browser panel and uses the existing Electron browser profile.

Account sign-in opens the HTTP(S) URL with the Windows default browser. The sign-in callback query is preserved.

Run the smoke commands with a temporary `HYDRA_HOME`. `native:smoke` verifies renderer startup and Host exit. `native:smoke:files` exercises workspace file operations, path confinement, and a live terminal. `native:smoke:browser` verifies same-tab browser actions, modal visibility, and zoom. `native:smoke:windows` verifies session windows, native preferences, and terminal cleanup after a window closes.

Run `pnpm --filter @hydraharness/harness-desktop run native:smoke:browser --smoke-browser-keyboard` from an interactive Windows desktop to verify keyboard focus. The smoke opens a foreground window and sends a mouse click, three letters, and Backspace to its own Browser fixture.
