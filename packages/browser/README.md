# browser/ — embedded browser family

This family gives each agent controlled browser tabs. Rust Desktop uses native views; standalone Web and Headless use Playwright Chromium. The Windows CEF preview adds accessibility observations, document-scoped references and native input. Browser annotations can attach bounded text and screenshot evidence to the user's conversation.

| Package | Role | ctx key |
|---|---|---|
| [`browser/`](browser/README.md) | Defines controlled-tab operations, observations and failures | `ctx.browsers` API |
| [`browser-runtime/`](browser-runtime/README.md) | Owns Browser approval and dispatches to Rust Desktop or standalone Chromium | Default `ctx.browsers` provider |
| [`tool-browser/`](tool-browser/README.md) | Exposes browser navigation/actions plus explicit upstream PageAgent controls | registers on `ctx.tools` |

The tool package owns the advertised schemas, prompt text, output limits and result cards. The Browser service owns its tabs, approval and provider-specific actions.

Install the matching Chromium binary for standalone browser operations; Desktop requires its native runtime. A missing runtime reports `BROWSER_UNAVAILABLE` without preventing other capabilities from loading.

Native profiles can contain signed-in website sessions. Browser permissions govern agent navigation, uploads and downloads; see the [runtime security rules](browser-runtime/README.md#security).
