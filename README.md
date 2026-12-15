<img align="right" src="packages/client/ui-primitives/src/hydra-logo.png" width="112" alt="">

# Hydra Harness

Hydra is an open-source workspace for AI agents. Use the Web UI, Hydra Desktop, or the command line to explore a repository, edit files, run tests, and review changes. Agents can also use a browser and delegate work to subagents. You choose the model, the workspace, and which actions need your approval.

[Documentation](https://guide.hydra.maihongphong.engineer/) · [npm](https://www.npmjs.com/package/@hydraharness/harness) · [Hydra Desktop](apps/desktop/README.md) · [CLI reference](apps/cli/README.md) · [Issues](https://github.com/MaiHongPhong2010/Hydra-Harness/issues)

**Developer preview.** APIs, configuration, and saved data formats can change. Use a separate profile when evaluating the native Rust Host.

## Run

### Run from npm

Use Node.js 22.x starting at 22.19, or Node.js 24 and above. Run this command in your project directory to start the Web UI without a global install.

```sh
npx @hydraharness/harness@latest web
```

Hydra opens your browser and prints the local address, usually `http://127.0.0.1:3080`. Over SSH, use the printed address with port forwarding. Add `--no-open` to skip the browser launch.

### Start your first task

1. Open **Settings → Models**. [Connect a provider](docs/user/guide/providers.md) such as Anthropic, DeepSeek, or OpenAI, or add a custom endpoint. Choose a default model.
2. Click **Choose workspace** and select the project directory. Review the project's settings before granting trust.
3. Start a chat, review the permission preset, and try a read-only task.

> Find the entry point for this project. Trace one request from start to finish, cite the files involved, and tell me how to run the relevant tests. Leave the files unchanged.

Follow the file references to check the answer. You can resume the conversation later or fork it to try a different approach. The [Web UI guide](docs/user/guide/index.md) explains project settings and workspace trust.

### Other ways to run Hydra

| Goal | Command |
| --- | --- |
| Run one task with a configured model and print the answer | `npx @hydraharness/harness --profile headless "Summarize the changes in this workspace"` |
| Launch a separately installed Hydra Desktop executable | `npx @hydraharness/harness desktop` |
| Install the persistent `hydra` command and open the interactive menu | `npx @hydraharness/harness` |

The first interactive launch needs a writable npm global prefix. After installation, run `hydra` to reopen the menu. Use explicit commands in scripts and CI. See [installation, updates, and removal](apps/cli/reference/README.md#persistent-command).

### Hydra Desktop

The npm package supplies the CLI and Web UI. For `hydra desktop`, keep `hydra-desktop` and `hydra-harness` together in a directory on PATH (both use `.exe` on Windows) or set `HYDRA_DESKTOP_BIN` to its absolute path. See the [Desktop setup guide](docs/user/guide/desktop.md).

The [native evaluation package](apps/desktop/README.md#native-package-evaluation) bundles Hydra Desktop, the Rust Host, and the Web UI. Keep the extracted directory together and open the Desktop executable directly. It runs without Node.js and uses `~/.hydra` by default. Existing installations use the [profile consolidation precautions](apps/desktop/README.md#native-package-evaluation) before upgrading.

### Run from source

Install Git and the pnpm version pinned in [package.json](package.json), then run the following commands with a supported Node.js version.

```sh
git clone https://github.com/MaiHongPhong2010/Hydra-Harness.git
cd Hydra-Harness
pnpm install --frozen-lockfile
pnpm run build
pnpm hydra web
```

Rebuild after source changes. To run Desktop from the same checkout, stop the Web server, install stable Rust and the [platform prerequisites](apps/desktop/README.md#build-and-run), then run both commands below.

```sh
pnpm run desktop:build
pnpm run desktop
```

## Models, presets, and plugins

| Setting | What it controls |
| --- | --- |
| Model | The provider that receives each request, the model's capabilities, and its context window |
| [Agent preset](apps/desktop/README.md#agent-presets) | Which tools a chat can use. In the Rust Host, Chat offers optional Web tools and Standard also supports file edits and commands. |
| Permission preset | The sandbox and the actions that require approval |

The Rust Host registers each core plugin once. Built-in and custom agent presets share those registrations and keep each session's state separate.

The Rust Host keeps Trajectory diagnostics and message feedback local. Model requests send the context needed for the task to the selected provider. Tools that contact external services can also send data to those services.

## Develop and contribute

- [Development guide](docs/development.md) covers setup, builds, and local checks.
- [Architecture](docs/architecture.md) and the [package map](packages/README.md) explain how Hydra composes plugins.
- [Build a plugin](docs/user/develop/basic/index.md) or [add a tool](docs/cookbook/adding-a-tool.md). Use the [`hydra-plugin`](https://github.com/topics/hydra-plugin) topic when publishing plugins on GitHub.
- Read the [contribution policy](CONTRIBUTING.md) and [instructions for coding agents](AGENTS.md) before submitting changes.

## Origins and license

Hydra Harness is an independent fork of [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness). Its Node.js runtime and Web UI use [Cordis](https://github.com/cordiverse/cordis) for plugin composition.

Hydra is released under the [MIT License](LICENSE) and retains the original DeepSeek copyright. See [third-party notices](THIRD_PARTY_NOTICES.md) for dependency licenses.
