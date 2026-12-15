# @hydraharness/harness-client-ui-settings-general

Settings shell, ownerless copy, and durable product-onboarding namespace. It occupies `sidebar.settings` with the trigger chrome and modal settings panel, projects the `settings.section` ledger into the navigation and the `settings.onboarding` ledger into one mounted step at a time, and registers everything on the Settings pages that belongs to no single feature — the trigger/header/close chrome content, the local configuration-file action, the General section and its seven General group slots, and the `settings` dictionaries. The slot types it renders into belong to ui-settings, the settings domain base; only the shell's own contract types live here, because they reference ui-sidebar's slot type and the base layer must depend on no `ui-*` package. Feature-owned rows (Permission, Language, Appearance), sections (Models), and conditional onboarding steps stay with their feature packages.

The shell ships no onboarding copy of its own — all text arrives from registrants. Nav labels may be locale-following thunks, so the nav projection resolves them through `resolveSlotLabel` and re-renders on the section ledger bump or the locale revision (an optional `ctx.get('locale')` read; no hard locale dependency). The onboarding ledger projects in ascending order and mounts exactly one step at a time. Visible steps own their dialog chrome and app-root `inert` lifecycle; a mounted step still resolving private facts renders null, so nothing paints or blocks while it decides. The active registrant receives its id, `complete()`, and an `openSection(id)` callback; completing or skipping transfers ownership to the next entry. Registrants own durable completion, capability readiness, copy, mutations, and their visible wrapper, so independently registered flows cannot stack and the shell does not become a second configuration fact source.

A loopback browser loads the provider's `hasDocument` capability through `settings.describe` and renders **Open configuration file** only when the Host confirms that a provider-owned local document can be prepared. The action sends the pathless, loopback-only `settings.openDocument` request; the Host resolves the provider path again, materializes an absent document, and hands it to a native text editor (`open -t` on macOS, bypassing a browser file association; the desktop file association on Linux and Windows; Windows association after `wslpath -w` translation on WSL). Open failures keep the action available and render a localized error. Reopening the dialog or reconnecting refreshes availability after a transient read failure or Host topology change. Remote browsers never register the action and never issue the privileged settings read.

The Host half registers `ui-onboarding` in the user-settings seam. Its composition base hides the shipped official DeepSeek row on a fresh Web installation; the Models page writes `false` when the user explicitly adds that provider and writes `true` when the user deletes it. The welcome step contributed by `ui-settings-models` reads and writes its `welcomeNoticeVersion` through the existing public settings boundary. The shell itself remains policy-free.

The Settings panel uses the shared [Modal](../ui-primitives/README.md#dialogs-and-menus) for keyboard focus and nested dismissal. Above 600 pixels wide it measures up to 1160 × 920 pixels with a 24-pixel outer margin. At 600 pixels and below it fills the viewport and places section navigation in a horizontally scrollable row. The active section’s underline follows the rounded bottom corners of its button. The frame stays fixed while longer sections scroll inside it. Closing a child dialog leaves Settings open; closing Settings restores focus to its trigger. The trigger keeps its localized accessible name when the sidebar collapses to the icon rail.

The native desktop's `hydra:open-settings` event opens the same Settings dialog in the receiving window.

An HTTPS window on the Rust Host includes **Remote access** in General. The link opens the current Host's browser access page in a separate tab.

When a background onboarding check finishes, Settings keeps the page the user already selected. The onboarding result can choose the initial page of the dialog.

Settings opens on the global configuration independently of the active chat. In a local window, **Settings scope** selects a registered project. **Workspace file** selects its shared settings or personal overrides. The project view offers Permissions, Plugins, and Agent presets. Switching documents opens the selected file's forms and closing Settings restores the global view. Project configuration takes effect after the Host confirms trust. The project view can open the trust confirmation or revoke trust for the selected project. The confirmation also opens when a chat enters a project with executable configuration and no saved trust decision.

General contributes Permissions, General, Composer, Popout Window, Notifications, Toys and Data management list slots under settings.general.{group}.item. A localized contribution label makes each row searchable beside section names. Empty groups collapse. Cards use a 680px content column and stack controls on narrow screens. The shell stores the selected document and leaves each feature's values with its owning form.

The launcher also renders feature-owned cards through `settings.launcher.notifications`; [Models](../ui-settings-models/README.md) owns the native DeepSeek notification lifecycle.

When the Host serves `action-cards`, General includes **Personalized recommendations**. Its live `enabled` setting defaults to `true` and controls future recommendation skill discovery and loading. Turning it off keeps previously proposed cards and their actions available. Hosts without that namespace show no recommendation preference.

## Model Experience

None, as the plugin renders browser settings UI; nothing here reaches a model request.

#### KV Cache effect

None; this package neither assembles nor sends a provider request.

## Known Limitations and Deferred Work

- The General section has no built-in rows; each row appears only when its owning feature plugin is mounted.
