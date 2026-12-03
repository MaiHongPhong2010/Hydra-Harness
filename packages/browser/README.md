# browser/ — embedded browser family

This family gives the harness a browser of its own: one Electron window per agent, opened on that agent's first browser action and closed with it. The model controls the page as a numbered text DOM (`[12]<button>Save</button>`) and acts by index through the upstream [PageAgent](https://github.com/alibaba/page-agent) engine (Core, LLM loop, and PageController) bundled into the view's preload; that control loop uses neither page screenshots nor a vision model. Browser annotations are a separate user-composer path and may add a bounded screenshot of a selected element or viewport region according to the desktop setting. Hydra harness, not the target webpage, owns the visible control surface.

| Package | Role | ctx key |
|---|---|---|
| [`browser/`](browser/README.md) | Defines controlled-tab operations, observations and failures | `ctx.browsers` API |
| [`browser-runtime/`](browser-runtime/README.md) | Owns Browser approval and dispatches to Rust Desktop or standalone Chromium | Default `ctx.browsers` provider |
| [`browser-electron/`](browser-electron/README.md) | Implements the Browser API over an Electron child process | `ctx.browsers` provider |
| [`tool-browser/`](tool-browser/README.md) | Exposes browser navigation/actions plus explicit upstream PageAgent controls | registers on `ctx.tools` |

The tool package owns the advertised schemas, prompt text, output limits and result cards. The Browser service owns its tabs, approval and provider-specific actions.

`electron` is an optional dependency. Without it the seam still loads and every call fails with `BROWSER_UNAVAILABLE`, so a deployment that cannot carry a ~200 MB binary — the single-exe build, for one — keeps the rest of the harness intact.

**The browser profile carries real SSO cookies.** It persists across sessions by design, which also means a prompt-injected page can steer the agent into acting as the signed-in user. Browser permissions govern agent navigation, uploads, and downloads. The residual exposure is in [browser-electron's security section](browser-electron/README.md#security).
