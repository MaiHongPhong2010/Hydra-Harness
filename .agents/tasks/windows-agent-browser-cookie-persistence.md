# Windows Agent Browser cookie persistence

Status: complete

The user confirmed that Windows Agent tabs should stop using incognito mode. Keep persistent cookies within the owning chat and preserve separation from personal tabs and other chats.

- [x] Confirmed the installed Windows preview and reproduced persistent cookies in its personal Browser. Its Agent tabs use private WebView2 profiles keyed by ephemeral IDs.
- [x] Implemented stable per-session profile paths in the current checkout and added restart and isolation scenarios to the native Agent smoke. Locked Windows Cargo metadata, JavaScript syntax checks, the Agent Note format, and Markdown wrapping pass.
- [x] Built the patched Windows preview and verified cookie write, reopen of the same conversation after process restart, and cookie isolation in another conversation with a disposable home and the installed CLI. The current checkout also passed the focused Windows Cargo check.
- [x] Installed the verified executable beside the original and updated the Start Menu shortcut. Reopened the shortcut metadata and verified its target, CLI arguments, AppUserModelID, and executable SHA-256.

The Start Menu shortcut opens `D:/Apps/Hydra Harness/Hydra-agent-cookies.exe` with the portable CLI version `0.1.1-rc.12`. The rebuilt executable uses release commit `d002792c33` with the Agent profile change. The original `Hydra.exe` and a backup of its Start Menu shortcut remain available for rollback.

The patched release source and shortcut backup are under `.hydra-build/agent-cookie-preview`. Cargo outputs use `apps/desktop-rust/target`. The initial smoke tried to create a projectless conversation with a fixed ID and the Host rejected it. The fixture creates and names a normal conversation on the first run and finds that conversation by its persisted title on the second run.
