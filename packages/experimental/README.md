# experimental/ — private experimental packages

This group contains prototypes and internal-only Cordis plugins that use the repository's real runtime without joining an official release. Its packages are private, carry no stability or support promise, and retain the same engineering, security, documentation, lifecycle, testing, and snapshot requirements as release packages.

| Package | Role | ctx key |
|---|---|---|
| `agent-team/` | Implicit-root Agent Teams roster, durable peer mailbox, shared task DAG, and runtime coordination | `ctx.agentTeams` |
| [`browser-lab/`](browser-lab/README.md) | Windows CEF Desktop Browser, scoped subagent, and BrowserGym benchmark | — |
| `tool-agent-team/` | Scoped model-facing Agent Teams tools and collaboration guidance | — |

The [subtree rules](AGENTS.md) define dependency isolation, release exclusion, and promotion.
