# @hydraharness/harness-client-ui-settings

The settings domain's base layer, with no presentation of its own. It provides `ctx.settingsScope`, the Host transport every preference row binds its durable namespace section through; `ctx.settingsSchema`, the synchronous schema-rehydration, validation, and immutable path-editing service used by settings plugins; and the settings slot types registrants fill: `settings.trigger` / `settings.header` / `settings.close` (chrome content), `settings.action` (ordered content-header actions), `settings.section` (one page per feature), `settings.plugins.tab` (feature-owned pages inside the Plugins section), and `settings.onboarding` (ordered feature-owned pages). It depends on no `ui-*` presentation package, so any feature that owns a preference can reach it; the settings SHELL — the `sidebar.settings` occupant, its navigation, and the chrome — lives in ui-settings-general, because a shell dependency on ui-sidebar would close a reference graph cycle through ui-layout and ui-theme. The shell's own contract types live beside the shell for the same reason.

The plugin injects `connection` and `remote` and owns the one `settings.describe` reader in the browser: a shared mirror holding the whole answer, refreshed on every forwarded `settings/document-updated` or `settings/registry-updated` event and on `connection/reset` (the first connection included — that read closes the window where a commit lands between the eager read and the SSE subscription). Schema operations are synchronous and live on the `settingsSchema` service. `ctx.settingsScope.bind(spec)` returns a per-namespace scope DERIVED from the mirror on the CALLER's context — the scope's disposer belongs to the calling fiber, binding adds no wire read, a row's activation never blocks on the settings transport, and every derived surface shows the same document revision at any moment. Cross-namespace surfaces (schema introspection, the served-namespace directory, `hasDocument`) read the same mirror through `ctx.settingsScope.describe()`, a read/fold face (`getSnapshot`/`subscribe`/`ensure`, plus `acceptView` folding a write answer in). The scope snapshot carries the resolved section, composition `base`, raw `user`, revision, writability, and host/memory mode; a field is overridden when it is present in `user`, even when its value equals `base`, and `unset` clears that override. Writes stay per-scope: one field path fenced by the namespace revision as `expectedRevision`; a committed write folds its answer back into the mirror with no re-read, a rejected or failed latest write triggers one mirror recovery read, and a superseded one leaves recovery to its successor. Without a `decode` in the spec, a section that is not a plain object, fails its rehydrated schema, or carries a schema envelope this client cannot rehydrate publishes no value at all, so a row renders its own absent state instead of a half-decoded one. The cold-boot read count is pinned by `apps/web/tests/startup-rpc-budget.e2e.ts`; a new direct `settings.describe` caller in client code is a regression against it.

`settings.plugins.tab` owners pass `query` and `active` to contributors. Retained tabs use `active` to refresh Host lists on selection while preserving local drafts. The Hooks tab forwards these props through `settings.plugins.hooks.item`.

`ctx.settingsNavigation.availability` publishes separate `plugins` and `connectorAccounts` flags from the mounted shell’s section and tab ledgers. `open({section: 'plugins', tab: 'all', target: {}})` selects global settings and opens the main catalog. `open({section: 'plugins', tab: 'connector-accounts', target: {}})` opens the registered connector-accounts tab, including from a closed dialog or a different active tab. Catalog navigation preserves the selected document when the target is omitted and accepts explicit workspace targets. Connector-account navigation selects global settings and rejects workspace targets. Each destination requires its own tab and the Plugins section to remain registered until document selection finishes. Navigation returns `false` when its destination is unavailable or a newer request supersedes it, without substituting another tab. Disposing the shell or settings provider removes subscriptions, clears pending requests, and withdraws both availability flags.

The read/fold face always carries its document target, including `{}` for the global document. `acceptView` ignores a write acknowledgment whose namespace revision is older than the held view, including when a newer invalidation refresh completes before the write response arrives.

The Settings panel addresses the global document. Programmatic callers can request a fixed workspace document; omitted targets remain global. Cached mirrors and revision-checked write queues retain their addressed document. Workspace and trust invalidations refresh matching mirrors; unknown workspace reads report an error without falling back to global settings.

The `settings.section` owner supplies `close` and `openSection(id)`. The latter selects a registered page, clears sidebar search hiding it, and focuses the destination heading; unknown ids leave navigation unchanged. Section data and writes remain with each registrant. See [SettingsSectionOwnerProps](../../../docs/subsystems/settings.md#client-section-navigation).

A `settings.onboarding` suggestion supplies the initial page. The settings shell keeps an existing selection made by the user.

The `settings.launcher.notifications` owner supplies `settingsOpen` and `openAccounts()`. The latter selects the global Accounts section through the existing Settings shell; contributors receive no external navigation capability.

## Model Experience

None, as the settings domain base serves browser preference storage and slot declarations; nothing here reaches a model request.

#### KV Cache effect

None; this package neither assembles nor sends a provider request.

## Known Limitations and Deferred Work

- **Remote browsers get no durable settings** — the settings RPCs are loopback-only, so a scope bound in a non-loopback browser starts `unavailable` and never crosses the wire; every row it backs is inert there.
- **One field per write** — `set` sends a single `set` op, so a row that must move two fields together has no transaction and publishes two revisions.
