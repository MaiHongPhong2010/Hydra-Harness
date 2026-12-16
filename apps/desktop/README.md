# Hydra Desktop

The [Cargo project](Cargo.toml) builds `hydra-desktop` and `hydra-harness`. The [Browser Lab shell](../../packages/experimental/browser-lab/cef-shell/native/README.md) is a separate Windows test fixture.

**Evaluation only.** Do not switch from an existing desktop installation until the [desktop migration acceptance checks](PARITY.md) are complete.

The local Desktop and Web interfaces share **Settings → General → Appearance** in the active profile. Light and Dark apply before the loading page appears and survive a restart. System follows the operating system. The packaged Host includes the saved choice only in loopback pages.

## Native package evaluation

Run `pnpm run build:official` to produce the normal Host, client and Web artifacts, then `pnpm run desktop:build` to build both Rust executables in the compatible Cargo target. Run `pnpm run desktop:package <desktop-executable> <host-executable> apps/web/dist <output-directory>` from the checkout. Its optional final argument selects a different built CLI entry. The output's parent must exist and the output itself must be absent. Node and pnpm are needed during these build steps only.

The [build orchestrator](build-native-package.mjs) first runs `node apps/desktop/build-host-web-formatter.mjs --check` to reject stale generated formatter resources. It assembles the client graph through the built CLI using an empty private profile with no inherited credentials and telemetry disabled. It verifies shell assets and client bundle revisions, then stops and reaps the Node assembly Host before publishing the native directory. Failure does not publish a partial output. For an already staged frontend, the lower-level [packer](package-native.mjs) accepts the two executables, staged directory and absent output directly. The formatter hashes the original dependency files and writes the combined notices with LF endings so the receipt matches a clean Git checkout.

The package has five root members: `hydra-desktop`, `hydra-harness`, `web-dist`, `hydra-native.json` and `licenses`; the executables have `.exe` on Windows. `licenses/native-web-formatter.txt` contains the embedded formatter's third-party notices. Move the complete directory together. Opening the Desktop executable starts its paired Rust Host directly without a Node runtime; `--smoke` checks HTTP readiness and clean shutdown without opening a window. Windows release Desktop builds use the GUI subsystem, so opening a shortcut does not allocate a console. Explicitly piped smoke output remains available. Invalid present installation metadata fails instead of selecting another runtime. An executable without a descriptor retains the source-preview launch behavior.

On Windows, the native main window puts File, Edit, View, panel toggles, and window controls on a single title bar. The blank space in the bar moves the window. Session pop-outs use the system title bar.

Packaged Desktop, Web, Headless, ACP, JSON-RPC and native plugin management use an explicit absolute `HYDRA_HOME` or default to `~/.hydra`. The Desktop WebView and Browser use that same home. Windows Agent cookies remain persistent and isolated per conversation. Existing data still requires the native writer's ownership marker. Selecting a directory does not adopt existing chat data. The [installation decision](../../.agents/notes/implemented/architecture/2026-12-10-native-installation-layout.md) records publication and rollback limits.

Before using this build with data under `~/.hydra/native-host`, stop every Hydra process and back up the complete `.hydra` directory. Consolidate the nested profile into `.hydra` and rename its `desktop-rust` directory to `desktop` while the application is stopped. Compare conflicting files and retain both versions until they are resolved. Preserve settings, credentials, sessions, attachments, plugin data, complete Browser profiles and the native writer's ownership marker. Startup does not merge or overwrite the previous profile automatically.

When task directories move, update their absolute paths in `storages/workspace.json` and `review-changes`. Each affected session also needs the new `cwd` in its header and the matching [project directory name](src/host_session_log.rs). Preserve the session ID and all event records. Verify the task directories, session associations and replay counts on the prepared copy before switching installations.

Run `node apps/desktop/tests/browser-native-agent-smoke.mjs rust-native <packaged-desktop-executable>` on Windows to exercise the packaged entry point and Agent-cookie restarts with a disposable default home and no Node available to the app.

Run `pnpm run desktop:smoke:native <extracted-package-directory>` to verify Desktop, Headless, Web, SDK and ACP using ordinary saved model settings and a local test provider. It verifies durable tool effects, policy refusal and chat resumption with Node absent from the app's PATH. The [build validation decision](../../.agents/notes/implemented/process/2026-12-10-native-package-build-and-validation.md) owns archive checks and the separate legacy/native CI artifacts. These checks do not replace the complete migration acceptance criteria.

## Rust Host startup preview

Use the native `hydra-harness` CLI with an absolute `HYDRA_HOME` pointing to a dedicated preview profile. `web` and `--profile web` start the Web UI on `127.0.0.1:3080` by default. Use `--host` for a specific address, `--port 0` for an automatically assigned port, and `--no-open` to suppress the browser handoff. A `--trusted-host` alias without a port uses the bound port. API requests and WebSockets check Origin against the authority of the current request. Ctrl+C stops the server and saves any interrupted turn.

### Authenticated local Web

Run `hydra-harness web --authenticate` on a loopback address to require a signed owner cookie for the Web application, its API and its event streams. Open the private launch URL printed by the process. The Host exchanges its token at `/`, redirects to the clean URL and accepts the cookie on that exact host and port for 30 days. Opening the launch URL again renews the same browser login when its current cookie is valid. `POST /api/authentication/logout` with the browser's Origin revokes that login across its tabs, closes its streams and clears its cookie. Browser logins on other authorities have separate cookies. [Native Web authentication](../../.agents/notes/implemented/architecture/2026-12-12-native-web-owner-auth.md)

API clients can exchange the process token at `GET /connect?token=…&interactions=none`. The separate cookie admits native HTTP RPCs and one `/api/remote.mux` WebSocket. `connectorAccounts/watch` streams the account roster. `remoteAccess/follow` sends the calling owner's baseline and stays open until cancelled or disconnected. Closing the socket revokes that API cookie. This mode serves the owner on an HTTP loopback listener. Browser invitations require HTTPS. Delegated resource access and interactive API peers require additional providers.

### HTTPS Web

Supply `--tls-cert <certificate-chain.pem>` and `--tls-key <private-key.pem>` to `hydra-harness web` to serve the Web UI, RPCs and WebSockets over HTTPS with owner authentication. Put the leaf first in the certificate chain and use one unencrypted PEM private key. The Host loads both files before binding; restart it to apply a replacement. `--public-host <hostname>` advertises a name on the listener's bound port and admits requests to that authority. The browser or API client must trust the certificate chain and verify the advertised name. [Native TLS listener](../../.agents/notes/implemented/architecture/2026-12-12-native-web-tls.md)

HTTPS can bind to a specified network interface. Browser and API cookies carry `Secure` and belong to the HTTPS authority. HTTP and HTTPS sessions have separate credentials. TLS owner sessions can use the Web, chat RPC and plugin graph over the network. Host file opening, the local HTTP Device Hub issuer and MCP OAuth callbacks require loopback. [Native authentication](../../.agents/notes/implemented/architecture/2026-12-12-native-web-owner-auth.md)

#### Token sign-in links

In a signed-in HTTPS Web window, open **Settings → General → Remote access → Private sign-in link**. **Copy address** copies the clean advertised HTTPS address. **Copy sign-in link** copies the private launch link, which grants full Host owner access and works until the Host restarts. Share it with authorized owners only.

On the receiving browser, open the private link directly or use the **Token or sign-in link** field at the clean address. The form accepts the raw Token or a full sign-in link for that HTTPS origin. Successful sign-in opens the clean address and establishes a browser session that can sign out independently. [Native Token sign-in design](../../.agents/notes/implemented/architecture/2026-12-12-native-token-sign-in.md)

#### Browser invitations

The invitation, device pairing, remote management and shared conversation pages load before the browser client. Their embedded CSS follows the [Web UI palette and icon rules](../../docs/web-styling.md), uses the system color scheme and gives touch controls at least 44px of height. Each page pins its inline stylesheet and script in the Host’s Content Security Policy. When either block changes, update its SHA-256 digest with LF line endings and rebuild the Rust Host. The HTTPS tests check both digests against the served HTML.

In a signed-in HTTPS Web window, open **Settings → General → Remote access** to create a QR code and link for another browser. The link uses the advertised HTTPS address. The receiving browser opens a confirmation page and acquires its own owner login when the recipient chooses **Sign in**. That browser can sign out independently. Share invitations with people authorized to use the Host as an owner.

An invitation is valid once and expires after two minutes by default. `--invite-lifetime-ms` changes the lifetime for new invitations. Cancel the current invitation from **Remote access** or create another to replace it. Restarting the Host clears pending invitations. [Native browser invitation design](../../.agents/notes/implemented/architecture/2026-12-12-native-remote-invite.md)

#### Device pairing

On a browser without a login, open the clean HTTPS address and choose **Request to pair**. On a signed-in device, open **Settings → General → Remote access → Pairing requests**. Compare the eight-character code with the applicant's screen, then approve or deny the matching request. Approval gives the requesting browser its own full owner login, including the ability to approve future devices. The applicant can cancel up to collection and sign out independently afterward.

Pairing requests expire after five minutes by default. `--pairing-lifetime-ms`, `--pairing-max-requests`, `--pairing-creation-interval-ms`, and `--pairing-poll-interval-ms` configure the fixed lifetime, retained capacity, global creation interval and applicant polling interval. The defaults are 300,000 ms, 32 requests, 1,000 ms and 2,000 ms. The lifetime must exceed the polling interval. Pending requests clear on Host restart. [Native browser pairing design](../../.agents/notes/implemented/architecture/2026-12-12-native-remote-pairing.md)

#### Signed-in devices

When Device Hub is enabled, **Settings → General → Remote access** lists the HTTPS browser credentials owned by this listener. Keep the app open to recognize the current browser profile. The list groups recognized logins and shows online, disconnected and waiting devices. Select **Sign out** on a different device and confirm its name to revoke the device's owner sessions and close their connections. Offline sessions remain eligible for revocation after a restart on the same HTTPS authority. Browser descriptions repopulate as devices reconnect. [HTTPS device directory](../../.agents/notes/implemented/architecture/2026-12-12-native-https-device-hub.md)

The **Devices** list also shows browsers waiting for approval or collection as **Pairing**. **Browser sign-in requests** owns the code and approval controls. A granted browser keeps that device row as it first connects. Once the browser reports recognized profile evidence, multiple grants for that profile can share a row. Denial, cancellation and expiry withdraw the pending row. [Pending device identity](../../.agents/notes/implemented/architecture/2026-12-12-native-pairing-directory.md)

#### Shared Session transcripts

Start an authenticated HTTPS chat Host with `--allow-session-sharing` to enable this provider. `--session-share-lifetime-seconds` sets the grant lifetime from issuance, defaulting to 3,600 seconds. `--session-share-max-grants` limits pending links and signed-in viewers together, defaulting to 64. Restarting the Host clears grants.

In a signed-in owner Browser, open **Settings → General → Remote access → Share a conversation**. Choose an existing Session and select **Create and copy shared link**. The card lists pending and redeemed links until their grants expire. Use **Refresh shared links** to read the current state.

The recipient opens the link and chooses **Open shared conversation**. The link can be redeemed once and grants a separate read-only cookie for that Session. The page shows user and assistant text from the selected version, updates as the conversation changes, and can load older pages.

Choose **Revoke link** in the share's row and confirm the Session name to end viewer access. Revocation or expiry ends open streams and removes access to the transcript. [Delegated access design and management API](../../.agents/notes/implemented/architecture/2026-12-12-native-remote-access-policy.md)

### Other native entry points

`hydra-harness desktop` runs the native window with the same Host and returns when the window closes. Both commands take `--frontend-dist` or read `HYDRA_FRONTEND_DIST`. Packaged builds can place staged assets in `web-dist` beside the executable. Desktop resolves the sibling `hydra-desktop` executable or uses `HYDRA_DESKTOP_BIN`. The preview CLI supports the built-in Headless, ACP, and JSON-RPC entry points and the `migrate` inventory. Native MCP/WASM bundles use the [Rust bundle manager](#native-bundle-installation). Legacy npm profile installation, overlay boot, and the WSL launch route still use the installed CLI.

The `rust-host` Cargo feature builds `hydra-harness`, a standalone process that serves the packaged Web UI over an ephemeral IPv4 loopback port. Pass the built frontend `dist` directory as its sole argument, set `HYDRA_RUST_DESKTOP_INSTANCE` to a 32-character lowercase hexadecimal identifier, and keep the process's input pipe open until shutdown. The process announces readiness using the Desktop Host format and echoes its identifier on `GET /_hydra/desktop-instance`. `host.describe` reports native process metadata. `workspace.list` reads the initialized version 2 JSON registry from an explicit absolute `HYDRA_HOME` and returns its display order and archive set. The normal Desktop shortcut still uses the Node Host.

Run `hydra-harness migrate --dry-run --profile web --installation <legacy-cli-package-directory>` to print a JSON inventory of a Cordis profile. The installation directory is the installed `@hydraharness/harness` package that contains `node_modules`. Pass `--home <directory>` to use a different profile root and repeat `--patch <file>` for invocation overlays. The command reads the bundle, profile, home, enablement and overlay layers in order and reports plugin identity, scope, conditional activation and migration status. It classifies `!!js` scalars without running them or printing their values. Repeat `--agent <id>=<agent.cordis.yml>` to analyze explicit Agent compositions alongside the Host graph. The report includes redacted composition diagnostics and plan counts; it does not infer Agent graphs from Host groups or certify a frontend artifact. Web RPC coverage and composition readiness remain separate, and the command does not activate the imported profile.

Run `hydra-harness migrate --inspect-data --home <closed-profile-directory>` to validate saved settings, version-one credentials, workspace registry and replayable transcripts without creating a writer or migrating credentials. It needs no installed Node package. `--max-log-bytes` and `--max-entries` bound inspection; budget exhaustion leaves data uncertified. Reports include source fingerprints and safe counts, never prompts or credential values. The source must remain quiescent: matching before/after fingerprints are not an atomic snapshot. Browser inspection counts directories without reading cookies or recovering chat ownership.

With `HYDRA_HOME` set to an absolute profile directory, `session.list` reads version 0 headers and matches projection checkpoints to the issuing session identity. `session.history` reads raw or Zstandard logs, expands packed chunks, and pages the selected transcript. It rejects unknown required events and preserves unknown events marked `ignorable: true`. Profile reads are read-only by default.

To exercise the Web UI on the preview, start a built Hydra Web Host on IPv4 loopback with a disposable `HYDRA_HOME`, `--no-open`, and a free port. Run `node apps/desktop/stage-host-web.mjs <build-host-origin> <matching-frontend-dist> <output-directory>`. Pass the resulting directory to `hydra-harness`. Staging records the rendered boot document and its client bundles alongside the shell assets. The Rust process serves the staged files after the build Host stops.

Build both binaries with the `desktop,rust-host` features, set `HYDRA_HOME` to an existing dedicated preview directory, and run `hydra-desktop --rust-host <host-executable> <staged-frontend-directory>` to open that UI in Desktop. The window starts the Rust Host directly and opens its verified loopback address. The preview uses the profile's settings and saves its WebView data separately from the installed shell. Files formatting still requires a Rust backend.

Run `hydra-harness --profile headless "task"` from the working directory with an absolute `HYDRA_HOME` pointing to a dedicated preview profile. Headless uses the profile's model settings, starts without a listener or frontend assets, and saves a new session that the Web preview can reopen. It prints the last non-empty committed assistant text followed by a newline. By default, exit status is 0 for a completed turn, 1 for other outcomes, or 130 for a handled Ctrl+C. A model error also prints its code and message on stderr. Native text tools are confined to the working directory and honor the permission default. Calls that need interactive approval are refused. Workspace plugin composition and the legacy Headless tool roster still require migration.

Use `hydra-harness --profile headless --verify "node --test" "Fix the parser"` to require a final check. Supply a trusted PowerShell command on Windows or Bash command elsewhere. The Host runs it once in the original directory after a completed turn and Agent shutdown, using the enabled Shell plugin, initial session sandbox and configured timeout. [Shell restrictions](#native-shell-and-background-jobs) apply. The command runs locally and can change files. Keep independent acceptance tests outside the editable project when the Agent could change the tests.

Wait for process exit before accepting the answer on stdout. With `--verify`, exit 0 requires the command to succeed. Exit 2 signals a failed or timed-out check. Host errors exit 1 and handled interruptions exit 130. A settled check prints `hydra: verification ` followed by JSON with `status` and the shell's nullable `exitCode` on stderr. An unsuccessful check includes bounded `stdout` and `stderr` tails with `text` and `truncated` fields. The check stays outside model requests and session history. A pass covers only the supplied command. [Verification design and evaluation](../../.agents/notes/implemented/feature/2026-12-14-native-coding-verification.md)

Use `hydra-harness jsonrpc` as an explicit runtime for the TypeScript or Python SDK with the same dedicated `HYDRA_HOME`. The TypeScript client takes `launch.command` and `launch.args: ['jsonrpc']`. The Python client takes `launch_args_override=(host_executable, 'jsonrpc')`. The handshake accepts a working directory, an optional configured provider and model, and an optional output cap. A prompt accepts text and inline PNG, JPEG, WebP, or GIF blocks with base64 `data`, `mimeType`, and an optional `name`. Image admission uses the Host's `attachment-local` limits and stores durable references. The response returns the committed message ID. Stdout streams session events and whole-session status. EOF or `shutdown` cancels active turns, saves their outcome, and releases the profile. SDK file receipts, subagent notifications, and profile plugin composition require additional runtime support.

`session/query` uses the same input blocks. The Host echoes `capabilities.sessionQuery: true` when initialization requests it. The TypeScript and Python SDKs use the query method in `run()` after this handshake. The Host routes the available `/compact`, explicit `/permission <preset>`, `/plan`, and `/goal` commands through the session's native command handlers. Ordinary input returns `{ kind: "prompt", messageId }`. Commands return `{ kind: "command", execution }` after their lifecycle events reach stdout. A separate `session.query.completed` notification carries the command ID, final response, and finish reason. When a command starts a turn or an automatic Goal, completion waits for that activity to settle.

Provide `onUserQuestion` in TypeScript or `on_user_question` in Python to receive questions and Plan reviews through the SDK. The callback enables `capabilities.userQuestions` and receives the request, including its session and available choices, with a cancellation signal. Return `{ answers: [...] }` with one answer for each question or `{ cancelled: true }` to dismiss. The runtime uses `user-question/ask` and sends `user-question.cancelled` when it aborts a pending request. Without a callback, SDK Plan mode presents its plan in the reply. Use `/plan off` to leave that mode.

Use `hydra-harness acp` as an [ACP v1](https://agentclientprotocol.com/protocol/v1/prompt-turn) agent over stdio. Set an absolute `HYDRA_HOME` for a dedicated preview profile. The client creates a fresh session with an absolute working directory and can run one prompt per session at a time. The Host sends committed assistant text through `session/update` and reports the terminal outcome in the prompt response. Inline images are available when the configured model accepts them. The client can cancel its prompt or answer a one-time approval request for a tool registered by the Host. Session load, additional directories, client-supplied MCP servers, and workspace plugin composition are outside this preview.

The Windows preview provides Agent Browser navigation, page observations, tab management, click, text entry, form filling, scrolling and viewport capture through the Desktop pipe. `browser-electron.controlEnabled` and the saved Browsing policy apply to every call. Auto-Pilot may act on Browsing set to Ask. Browsing set to Block denies the call in every preset. WebView2 is the default. Each conversation has a persistent Agent profile. A compact result can refer to a complete observation still in context for the same connection, tab, document and URL. Use `browser_state` to request a fresh full observation.

On Windows x64, set `HYDRA_RUST_CEF_WORKER` to the absolute path of a trusted matching `hydra_cef_worker.exe` from the [CEF build](../../packages/experimental/browser-lab/README.md#continuous-integration) before starting Rust Desktop. Keep its DLLs, locales and resources together. Unset the variable and restart to use WebView2 for Agent tabs again. Shell and manual tabs use WebView2 in either mode. CEF starts on the first Agent request and stores separate profiles under `desktop/browser/cef-agent` in the Hydra home. Changing the conversation releases its worker. WebView2 login recovery is unavailable in this mode.

The [native CEF package](CEF.md) offers 41 Browser tool names, including aliases, file transfers, scoped observations, history, diagnostics and PageAgent. Browser Lab and five privileged debugging tools have separate opt-ins. The [implementation note](../../.agents/notes/implemented/architecture/2026-12-12-native-cef-browser.md) describes session ownership and revocation.

`browser_screenshot` and `browser_take_screenshot` capture the visible Agent tab after its HTTP or HTTPS page settles. A plain `filename` saves a PNG under a unique directory in `$HYDRA_HOME/browser-artifacts` and returns the path. With an image-capable model, omitting `filename` creates a durable chat attachment and includes it in the next model request. Run `node apps/desktop/tests/browser-native-agent-smoke.mjs rust-desktop <desktop-executable> <host-executable> <staged-frontend-directory>` to check viewport capture, tool result replay, and cookie persistence and isolation on Windows.

The writable chat preview uses a dedicated `HYDRA_HOME`, `HYDRA_RUST_CHAT_ENDPOINT` for the full HTTPS or `http://127.0.0.1` Chat Completions URL, `HYDRA_RUST_CHAT_MODEL` for the model ID, and optional `HYDRA_RUST_CHAT_API_KEY`. An empty home initializes the [version-one native profile](../../.agents/notes/implemented/architecture/2026-12-10-native-profile-format.md); unsupported markers refuse without upgrading. It takes an exclusive writer lock. `workspace.create` adopts an existing directory and `session.create` accepts a workspace, a standalone task, or an absolute working directory. Workspace associations survive restart once the chat has a saved transcript. Browser WebSockets carry committed events and status. The preview executes `todo_write` and sends its persisted result back to the model.

`workspace.archiveSession` and `workspace.unarchiveSession` write the global archive set in the existing workspace registry. Archiving hides a chat from the workspace list and keeps its original position for restoration. Active clients receive the committed archive set.

Rename and manual reordering of projects and chats use the same registry. Removing a project registration keeps its directory and transcripts. Its chats appear under Ungrouped, and registering the same directory again creates a new workspace identity.

Each session runs one turn at a time. A prompt can start the next turn in submission order or steer the current turn at its next model step. `session.updateQueue` edits or removes a pending prompt and can move a queued prompt into the active turn. `session.cancel` saves the partial reply and leaves pending prompts in the queue. Reopening the chat restores its queue. A new prompt starts processing it again.

`session.search` scans committed, currently selected user, assistant and steering text using literal token phrases. Results contain bounded snippets and pagination metadata. Unicode normalization approximates SQLite `unicode61`; exact tokenizer parity and large-corpus performance remain unverified. `session.delete` reserves an idle conversation and its revisions and subagents, drains their owned jobs and removes private session trees and workspace references. Busy sessions and direct deletion of subagent-owned sessions are refused. Links are never followed during removal.

The chat composer lists commands when you type `/`. Use `/new`, `/rename [title]`, `/branch` and `/archive` to manage the current chat. `/init` asks its agent to maintain workspace instructions. `/share` requires confirmation before copying, downloading or handing visible chat text to the system share picker. `/mcp` lists configured MCP servers and their reported state.

`/model` and `/reasoning` use the selected session's model directory. `/fast` checks that route's supported tiers before offering a global processing preference. Enabling Priority requires acknowledging potential extra charges. `/status` separates the recorded context measurement from the selected model's capacity. The Host reports the authentication mode when known. Account usage requires a single verified account. An API key provides no account quota by itself.

`session.fork`, `session.revise` and `session.selectVersion` preserve immutable history while selecting the active prompt path. Forks retain completed events, image references and title provenance. The `/branch` picker chooses where the child runs. `worktree: false` keeps the original workspace. `worktree: true` requires a Git worktree and refuses to create a child if the checkout fails or the folder is outside a repository. Omitting the option creates a managed worktree in a Git project and keeps the source folder elsewhere. The checkout includes the source's dirty file bytes. Its saved working directory drives file, Shell and Review operations. Staged versus unstaged classification is not retained. A source repository containing the private Host profile is refused. Failed owned checkouts remain available for diagnosis.

Enable `suggested-prompts.enabled` for model-generated suggestions from authorized project files. The Host logs the auxiliary request before network access and persists the result. The live Agent reuses that batch until refresh; restarting the Host generates a new batch. `suggested-prompts-provider` configures input/output limits, timeout and project filenames. Suggestions use the selected model with normal reasoning. MCP resources and canonical concurrent-request coalescing remain unfinished.

The optional `hydra-native:session-titles` plugin saves a fallback from the first eligible human text and accepts `session.rename` with `sessionId` and `title`. The `session-title` namespace configures `fallbackMaxWords`, `fallbackMaxBytes` and `maxTitleBytes`, defaulting to 5, 40 and 80. Accepted titles are normalized, UTF-8 bounded, log-only `session/title` events. Rename returns the accepted text and event sequence; titles survive restart and reach live, history and list projections without entering model input. A named blank chat needs no model request. The [native title decision](../../.agents/notes/implemented/architecture/2026-12-10-native-session-titles.md) owns writer coordination and validation; the [application fixture](tests/fixtures/host-titles.rs) and [snapshot](tests/snapshots/native-session-titles.json) exercise persistence and rename.

The native composition enables `hydra-native:session-title-first-prompt-llm` to improve a fresh, non-fork chat's fallback without waiting for the main reply. The alternative `hydra-native:session-title-all-prompts-llm` regenerates after each eligible human message, including inherited input. Only one provider may be enabled, and it requires the title service. Their matching settings namespaces expose `targetWords`, `targetCjkCharacters`, `maxInputBytes`, `maxOutputTokens` and `timeoutMs`, defaulting to 5, 10, 4096, 64 and 60000. Optional nonempty `provider` and `model` must be supplied together; otherwise the call uses the exact logged main route. Oversized framed input, timeout or invalid output retains the existing title. A user rename cancels generation and pins the name. Provider changes apply after Host restart. The [background-call fixture](tests/fixtures/host-title-llm.rs), [provider-wire fixture](tests/fixtures/host-title-models.rs) and [application snapshot](tests/snapshots/native-session-title-llm.json) exercise cancellation, late writes, requested versus provider wire caps and exclusion of auxiliary usage from chat totals.

The preview accepts PNG, JPEG, WebP, and GIF prompt images. The `attachment-local` settings default to 50 MiB per source image, 20 image occurrences and 200 MiB per prompt, 64 million decoded pixels, and a 65,535-pixel source edge. Inline uploads, binary receipts, and workspace `read_image` share storage normalization. The defaults retain at most 4,194,304 pixels and an 8,192-pixel edge, with a 4 MiB encoding target. The Host applies EXIF orientation, keeps the first animation frame, and converts embedded color profiles to sRGB. Clean single-frame sRGB PNG, JPEG, and WebP can retain their bytes. Normalized images use JPEG for opaque pixels and WebP for transparent pixels.

The Host validates the batch before publishing image references with a digest of the bytes saved under `attachments/v1/objects`. `session.attachment` serves media referenced by the requested session and verifies its digest. The Chat Completions adapter resolves the references again for later steps and after restart. Provider request limits apply separately. Native releases include the [image codec notices](licenses/native-image-codecs.txt).

An authenticated client can stream an ordinary file with `POST /api/session/uploadFileBinary?sessionId=…&name=…` and `Content-Type: application/octet-stream`. A successful upload returns `value.receiptId`. Submit `{ "type": "file", "receiptId": "…" }` in the prompt content for that session. The saved message contains the file's digest, display name and byte count. The receipt expires when its pending prompt leaves the queue or the Host restarts. ZIP session export includes the original bytes, including empty files.

The model receives file names and sizes. A session with local workspace access and the `read` tool also receives the verified local path. `read` handles UTF-8 file contents with its normal line ranges. Context measurement counts the same file description on each occurrence. [Attachment decision and fixtures](../../.agents/notes/implemented/architecture/2026-12-11-native-ordinary-file-attachments.md)

For PNG, JPEG, WebP, and GIF, add the declared MIME type as `mediaType` on the binary upload URL. A successful upload returns `value.image` and a `value.receiptId`. Submit the same `file` receipt part to create an image block in the transcript. The upload and inline image formats share the native image limits and immutable storage. A mixed prompt counts each image occurrence and its source byte count toward the message limit.

Set `HYDRA_RUST_CHAT_FROM_SETTINGS=1` to use a dedicated preview profile seeded with `settings.yaml`, `.credentials.yaml`, or `.env`. The Host reads and edits explicit `openai-completions`, `openai-responses` and `anthropic-messages` routes in `llm-pi-ai.providers`. Known provider IDs inherit the embedded installed catalog, API and endpoint. Unknown routes supply `baseURL`, `api` and a nonempty `models` list. Omitting `models` or using an empty list serves the installed catalog; `modelOverrides` customizes known IDs without replacing its other entries. An override cannot rename a model or accompany a replacement list. Native catalog metadata is generated from the pinned pi-ai data by `pnpm run gen-native-model-catalog`; `verify-native-model-catalog` checks drift in `doc-sync`. The binary embeds the data and reads no Node packages at runtime. Additional model fields include `name`, `input`, `maxTokens`, and `contextWindow`. A chat keeps its recorded model when reopened. `session.selectModel` saves the new default and applies the selection at the next model request. The global settings RPCs also edit `agent-default-model` and `ui-onboarding` while preserving unrelated YAML and comments.

Configured model fields win over installed metadata, followed by provider `defaultContextWindow`, `defaultMaxTokens` and `defaultInput` for unknown models; capacity fallbacks are 131072 tokens and text input. An empty model input list inherits rather than narrowing an installed vision model. Catalog output capacity does not create an optional Completions or Responses request cap. Explicit model `maxTokens` supplies a request cap; Anthropic’s required cap uses the resolved output capacity. A provider with no usable native model is unavailable. Google routes currently support media only. Account sign-in and transport options depend on the selected adapter.

Native HTTP model streams share a [bounded SSE decoder](../../.agents/notes/implemented/architecture/2026-12-12-native-provider-neutral-models.md). It accepts LF, CRLF and CR line endings, an initial UTF-8 byte order mark and events split across network reads. Each adapter checks its own completion signal. Disconnecting mid-event cannot commit a successful answer.

Completions `compat` supports `supportsStore`, `supportsDeveloperRole`, `supportsReasoningEffort`, `supportsUsageInStreaming`, `maxTokensField`, `requiresToolResultName`, `requiresAssistantAfterToolResult`, `requiresThinkingAsText`, `requiresReasoningContentOnAssistantMessages`, `zaiToolStream` and `thinkingFormat`. Supported formats are `openai`, `deepseek`, `openrouter`, `together`, `qwen`, `ant-ling` and `zai`. Model values win over provider values, then installed values. Controls are saved as read-only native request-header metadata. Unsupported configured switches fail validation. Hydra keeps its own HTTP identity and omits installed client headers, session affinity, optional cache controls and deferred-tool hints. The [Headless fixture](tests/fixtures/host-model-catalog.rs), [catalog transcript](tests/snapshots/native-installed-catalog.json) and [Completions history snapshot](tests/snapshots/native-completions-compat.json) exercise inheritance and dispatch. Explicit SDK caps also respect resolved model capacity.

Responses routes send stateless requests with `store: false`, typed streaming, function tools, prompt images and `max_output_tokens`. Successful turns save completed output items, including encrypted reasoning and assistant phase, in the existing assistant replay envelope. Later steps and restarted processes replay those items only for the same provider, model, endpoint and effective credential. Other routes retain visible text and tool results without opaque state. An unknown or inconsistent replay envelope also falls back to canonical history. An incomplete output-token response keeps partial text and drops tool calls and opaque state; failed, inconsistent, oversized or unfinished streams cannot dispatch tools. [Headless fixtures](tests/fixtures/host-responses.rs) and their [turn](tests/snapshots/native-responses-turn.json) and [failure](tests/snapshots/native-responses-failures.json) snapshots exercise these paths. Provider-hosted tools and account sign-in adapters require additional native implementations.

Anthropic routes use resolved model capacity for the required output cap and pin Messages API version `2023-06-01`. They use `x-api-key`, translate images and function schemas, group adjacent tool results into user content, and retain error flags. Completed thinking signatures and redacted blocks survive tool steps and restart only on the same credential and route. A token limit drops partial tool calls while retaining usable signed blocks. Failed streams cannot dispatch tools. Completed thinking requires a signature except for exact Kimi Coding models whose installed Messages metadata permits an empty signature. Replay still requires the same provider, model and credential scope. The [Headless fixtures](tests/fixtures/host-anthropic.rs), [turn snapshot](tests/snapshots/native-anthropic-turn.json) and [failure snapshot](tests/snapshots/native-anthropic-failures.json) cover these paths. Hosted tools and paused server-tool turns require further native support.

Each model can declare `reasoningEfforts` as `false` or a map such as `{off: null, low: low, high: high, max: ultra}`. Keys are the exact offered selector IDs in `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max` order; string values are provider spellings. Only `off` may be null. A map containing only `off` requires an explicit wire value and selects Off automatically. An omitted field inherits the installed model’s controls and offers none for an unknown model. Provider `reasoning` sets a default; an explicit `reasoningEffort` selection wins. A default unsupported by one model leaves the catalog visible and refuses that model's requests. OpenAI routes send the mapped value in `reasoning_effort` or `reasoning.effort`; null Off omits the option, so declare the endpoint's explicit disable value when omission would retain thinking.

Anthropic uses `thinkingBudgets` for manual thinking: configurable defaults are `minimal: 1024`, `low: 2048`, `medium: 8192`, `high: 16384`; `xhigh` and `max` use the high budget. Manual declarations use canonical level names as their values. Provider or model `compat.forceAdaptiveThinking: true` selects adaptive thinking and maps values to `output_config.effort`; the model's setting wins. Off accepts null or `disabled`, sends disabled thinking and excludes saved thinking from that request. Budgets are safe integers of at least 1024 and must fit below the model cap and any lower SDK cap. The picker omits built-in manual thinking levels that exceed or equal the model cap. Explicit budgets and defaults must fit. A smaller request cap can still preclude a selected level. Resolved controls and default origins are logged; restoring a default allows later provider edits to apply. [Headless fixtures](tests/fixtures/host-reasoning.rs) and their [parameter](tests/snapshots/native-reasoning-parameters.json) and [selection](tests/snapshots/native-reasoning-selection.json) snapshots cover resolution and restart.

The provider directory includes dormant installed routes whose default metadata the native Host supports. A configured shipped provider keeps `declared: false`; removing its profile restores its dormant entry. Unsupported defaults require a serviceable explicit profile, and endpoint templates require a resolved `baseURL`.

Explicit credential references take precedence over stored provider records and ambient discovery. With no explicit references, the Host reads API-key records at `llm-pi-ai/<provider>` in the existing version-one `.credentials.yaml`; a stored key wins, and a record's scoped environment overrides global references for the provider's declared names. Standard provider environment names come from the embedded metadata. Anthropic prefers `ANTHROPIC_AUTH_TOKEN` (Bearer), then `ANTHROPIC_OAUTH_TOKEN`, then `ANTHROPIC_API_KEY`. OAuth-prefixed Anthropic tokens and stored grants require additional native account support and fail before network I/O. Missing explicit references or an unsupported grant never select a different ambient identity. Opaque replay also distinguishes authentication header kinds. [Headless/protocol fixtures](tests/fixtures/host-provider-auth.rs) and their [activation](tests/snapshots/native-provider-activation.json) and [authentication](tests/snapshots/native-provider-auth.json) snapshots cover these paths.

Configured pi-ai vision routes resize request images within per-model limits and count every retained occurrence by its actual base64 length. Provider defaults allow `maxRequestImageBytes` of 20 MiB and `maxRequestImages` of 50, with `imageOffloadCountQuantum` of 10. `requestImageBudgetCount` defaults to 20 for the per-image byte allocation and `requestImagePixelBudget` to 4,194,304 pixels. `requestImageMaxDimension` and `requestImageMaxBytes` set optional per-image caps. The `attachment-local` settings section controls shrink factor, byte headroom and compression concurrency for pi-ai and native DeepSeek Messages. [Image controls and protocol behavior](../../.agents/notes/implemented/architecture/2026-12-11-native-pi-ai-image-budget.md)

Chats with images can switch to a text-only model. The Host sends a short attachment reference in place of each historical image and preserves the original media in the session. A text-only summarizer receives the same references for its selected history. An image-capable model can receive the retained images again. New image prompts and `read_image` require image support on the selected model. [Historical image projection](../../.agents/notes/implemented/architecture/2026-12-11-native-text-only-image-history.md)

An `apiKeyEnv` reference or a member of `apiKeyFallbackEnvs` resolves from the inherited environment, then `.credentials.yaml`, then the launch directory's `.env`, then the profile's `.env`. The credential RPCs report the source and let the Models page edit managed references. Fetch makes a bounded `GET /models` request and returns a draft for Apply. Anthropic listing follows `has_more` and `last_id` through at most 32 pages, four megabytes and a 30-second overall deadline; invalid pagination returns an error rather than partial candidates. A saved key follows its configured listing URL and protocol, and a typed draft key applies to its one probe. Native model HTTP requests use the product `User-Agent` with the native Cargo package version. The Host notifies connected clients after a settings or credential write.

For pi-ai and DeepSeek API-key listings, Fetch keeps the first usable row per model ID and skips disabled, hidden or malformed rows. An empty listing returns no candidates. A nonempty listing with no usable rows reports an error. For pi-ai, the installed catalog can fill missing names and context lengths only when the provider ID, API, listing URL and model ID all match. Only the server can supply a draft output limit.

The native `authorization` RPCs offer API-key sign-in for embedded standard key flows and Anthropic. `begin` returns an attempt ID; `state` exposes a masked-input prompt, and `answer` commits its key to the provider's canonical record. Public responses, Host events and chat logs contain no key values. Duplicate attempts and sign-out during a pending attempt are refused. Cancellation before an answer leaves the store unchanged; an admitted answer finishes its atomic commit before a subsequent cancel or sign-out. Empty keys or storage failures produce a generic failed attempt. Completed attempts remain observable for five minutes, with at most 128 retained; pending attempts survive that eviction. Restart clears transient attempts and retains committed records.

`authorization.logout` without an account ID forgets one local credential record, including orphan records. It preserves reference keys, sibling records and Browser sign-ins. API-key flows have no account inventory or usage reports. The [native authorization decision](../../.agents/notes/implemented/architecture/2026-12-09-native-provider-authentication.md) and its [Headless fixture](tests/fixtures/host-authorization.rs) cover commit ordering and restart behavior.

### Dedicated DeepSeek

The optional, enabled-by-default `hydra-native:deepseek` plugin owns `deepseek-official` and the `llm-deepseek` settings section independently of pi-ai's `deepseek`. Its catalog is advisory: unknown ids resolve as text-only, and declared generation-only models refuse conversation. Output defaults and explicit overrides follow the [adapter's configuration](../../packages/llm/llm-deepseek/README.md). Request headers retain effective thinking, output-cap provenance, idle time and image budget. External invalid edits keep the complete last valid configuration generation.

The official URL defaults to `https://api.deepseek.com/anthropic/v1/messages`. An `/anthropic` base, an explicit `/messages` URL, or a model that declares only the Messages endpoint selects that transport. Other custom bases and explicit `/chat/completions` URLs use Chat Completions. Both transports use the same plugin and provider ID. Messages authenticates with `x-api-key`, replays ordered text, thinking and tools, and closes on `message_stop`. Chat Completions uses Bearer authentication and closes on `[DONE]`. Each transport uses an outstanding-read idle deadline and records final usage.

On Messages models, `systemPromptUpdate: in-history` keeps the initial instructions at the head and applies changed instruction sections after their user or tool-result turn. `toolUpdate: in-history` records additions and removals at the same boundaries. `toolUpdate: addition-only` rebuilds the declarations at a removal and defers later additions until their recorded activation. The `deepseek-flash` model declares `in-history` system updates and `addition-only` tool updates. API-key model entries and Account model overrides use the same capability settings. A session restores its accepted changes from the selected history. A successful compaction makes the next request establish a new baseline.

Messages uploads request image variants through Files and reuses their IDs within the same endpoint root and credential. An expired or rejected ID can cause one refresh before streaming begins. Eligible Files failures send inline images under `maxInlineRequestImageBytes`. The Files budget is `maxRequestFilesBytes`. Both count repeated occurrences, enforce `maxImagesPerRequest`, and use [durable image offload](#image-offload) for over-budget requests. The image settings and Files retry, expiry and bounded quota cleanup are recorded in the [Messages and Files decision](../../.agents/notes/implemented/architecture/2026-12-11-native-deepseek-messages-files.md).

The profile-generated anonymous user ID and current session ID stay in transport-specific HTTP headers. Summary requests add the corresponding compaction header. The HTTP(S) proxy belongs to the configured route. Discovery at a changed endpoint or proxy requires its own draft key. Direct key fallback buffers each attempt within a 64 MiB Host memory limit. A failed stream cannot dispatch tools. [Dedicated provider decision](../../.agents/notes/implemented/architecture/2026-12-10-native-dedicated-deepseek.md)

DeepSeek Messages uses one request-extension registry per Host. A native effect can contribute one top-level JSON field or one `x-deepseek-harness-` header for the lifetime of its registration. Fields cannot replace base request members. Contributors can confirm HTTP acceptance after a 2xx response, before streaming starts. Requests from a subagent carry its type and its recorded direct creator ID when present. Model requests include the conversation context needed for the turn. All presets omit the saved Session log and the list of installed plugin packages. [Request extensions](../../.agents/notes/implemented/architecture/2026-12-11-native-deepseek-request-extensions.md)

### Processing tier

The global `llm-speed.tier` setting accepts `standard` or `priority` and defaults to `standard`. Responses and Codex models advertise both choices and send `service_tier: default` or `service_tier: priority`. Other native protocols use ordinary processing; a global Priority preference remains visible as `requestedServiceTier` without an effective tier. An explicit unsupported request tier fails before network dispatch.

Committed request headers contain the effective and requested choices plus `adapterDefaults.serviceTier` when they come from the global preference. A preference change applies at the next prepared request. An explicit tier stays pinned within its running Agent. A new Agent resolves the current preference rather than adopting a historical call's tier as its default. Auxiliary summaries resolve their preference independently of a pinned conversation choice. Provider-reported tiers remain optional `serviceTier` metadata on the committed finish chunk and can differ from the requested choice. A missing report stays absent. Changing the tier on a cached Codex socket sends full canonical input rather than a continuation delta. These controls do not establish provider entitlement, pricing or response speed. The [native tier decision](../../.agents/notes/implemented/architecture/2026-12-10-native-processing-tier.md), [executable fixture](tests/fixtures/host-service-tier.rs) and [application snapshot](tests/snapshots/native-processing-tier.json) own resolution and replay.

### Decision model

The built-in `hydra-native:browser-decisions` plugin registers once across standard, code, Cordis, chat and minimal presets. [Decision model](../../docs/user/guide/providers.md#choose-a-decision-model) starts Off. Each step offers `process_decide` and `browser_decide` only while enabled. The executor checks live settings again and captures the initiating step's model or resolves the exact pinned pair. A tool-free auxiliary request records `decision/request` in that session. The normal tool result carries only validated advice or an unavailable message. The calling agent retains execution and permission checks.

The [decision settings](../../packages/browser/browser-decisions/README.md) apply globally. Chat requests use the existing provider adaptations for reasoning, output limits and credentials. The native Jev choice uses the dedicated choice endpoint at `https://www.jevai.org/api/v1/decisions` with a separate key reference. Native configuration rejects other Jev origins. No decision provider receives the conversation transcript automatically.

### Model request recovery

Configured API-key and ChatGPT providers accept `retryPolicy`. Omission selects normal mode with five retries for `EMPTY_RESPONSE`, `RATE_LIMIT`, `SERVER`, `TIMEOUT` and `TRANSPORT`, exponential delays from 500 to 10000 milliseconds and 0.1 symmetric jitter. Normal mode accepts `maxRetries`, `retryableCodes` and `backoff`; always mode accepts `backoff` and ignores inactive normal fields. Backoff fields are `initialDelayMs`, `maxDelayMs` and `jitterRatio`. An accepted Retry-After hint sets the exact delay. An over-cap hint stops normal recovery; always mode uses local backoff. Always mode retries permanent failures until success, cancellation or plugin disposal.

Recovery records `llm/retry` and `llm/retry-started` inside the same open turn and step. Failed partial output does not enter the next model input or dispatch tools. API-key fallback has a separate zero-delay budget and resets at each step. The optional `hydra-native:llm-retry` provider can be disabled live; disablement cancels and drains pending waits without requiring a restart. The [native recovery decision](../../.agents/notes/implemented/architecture/2026-12-09-native-model-request-recovery.md), [Headless fixtures](tests/fixtures/host-retry.rs) and [turn snapshot](tests/snapshots/native-retry-turn.json) own policy capture, redacted failure classification and log validation.

### Context compaction

The optional `hydra-native:compaction` provider uses startup enablement. Its `compaction-basic` settings accept exact provider/model overrides. The pressure trigger is the smaller of the configured fraction of the context window and the window remaining after the request output cap and `headroomTokens`. The default reserve is at most 65,536 tokens. It shrinks to leave at least the configured threshold fraction of the remaining message budget, rounded down. Explicit reservations stay exact. Summary `maxTokens` defaults to the configured headroom or 65,536. For zero headroom, supply a positive summary cap. Optional [tool-result pruning](#tool-result-pruning) runs before summary selection. Automatic compaction retains balanced tool-call/result units and the newest unit. Context overflow has an independent finite recovery budget and retries only after a durable replacement. Always-mode request recovery delegates to compaction before applying its fallback.

When automatic compaction is enabled, the next step after a provider/model selection checks committed history against the destination's budget before admitting queued input. Compaction uses the last answering route's summary policy. A failed check ends the turn with `MODEL_SWITCH_COMPACTION_FAILED` and preserves the previous request header, queued input and completed checkpoints. The selection RPC records the pending choice without a model call. [Model-switch compaction](../../.agents/notes/implemented/architecture/2026-12-11-native-destination-model-compaction.md) The [small-window transcript](tests/snapshots/native-small-provider-switch.json) follows a Chat session across two providers with the same model ID.

Argument-free `/compact` performs one balanced head reduction while the agent is idle, including when `auto` is false. Waking prompts and concurrent compaction receive a busy result. Cancellation closes the attempt and leaves the original message nodes on the model surface. Committed image offload decisions still apply. Restart closes an interrupted attempt before accepting new work.

DeepSeek vision routes estimate each retained image from the model's target dimensions and the visual token grid. Messages also accounts for preview text. Offloaded images cost their replacement text, including an available local path, and text-only DeepSeek routes use their short image references. Compaction applies these estimates to pressure, retention and the checkpoint size comparison. A summary retry remeasures its selected span after image offload. `shadowedTokenCount` stores the existing structural estimate for replay. [Route image pricing](../../.agents/notes/implemented/architecture/2026-12-11-native-route-image-token-pricing.md)

A direct auxiliary model call receives the captured request's system prompt, tools and selected history, followed by the canonical compaction instruction. Only nonempty text enters the framed checkpoint; reasoning and tool intent remain in raw provenance and never dispatch tools. The checkpoint must price smaller than its source. Summary, replacement and successful close share a synced append before becoming visible. ChatGPT summarization requires a separately configured API-key summarization target because its native adapter rejects explicit output caps. The [native compaction decision](../../.agents/notes/implemented/architecture/2026-12-10-native-context-compaction.md) owns storage validation and attribution limitations; [executable fixtures](tests/fixtures/host-compaction.rs) and the [application snapshot](tests/snapshots/native-compaction-turn.json) exercise the shared runtime.

### Image offload

The enabled-by-default `hydra-native:compaction-image-offload` plugin is shared by every Agent preset. When a configured pi-ai vision or dedicated DeepSeek route exceeds its request image budget, the Host records the oldest selected image occurrences and retries the same step. Summary recovery selects only from the current compaction region. Later requests on any route use a text placeholder at the selected positions. The original attachment references and bytes stay available through Session history. [Decision and keyless verification](../../.agents/notes/implemented/architecture/2026-12-11-native-image-offload.md)

### Native tool observations

With `agent-mutations.verifyWrites` enabled, Agents offering file edits and a fresh shell receive coding guidance to reproduce bugs, check the final changes and regressions, review the diff and disclose unverified work. This guidance follows the preset's runtime context setting and stays out of Plan mode. Only the caller can request the [Headless final check](#other-native-entry-points).

The Rust Host enables `hydra-native:mutations` by default. To opt out, disable it in the plugin inventory and restart the Host. It runs after direct tools complete. A repeated `read` or a successful foreground shell command can return unchanged text by reference or show the changed lines relative to an earlier result in this turn. Use `read` with `full: true` for the complete requested range within the normal read limits. Identical single-text results from MCP, WASM, Web, subagent and LSP tools can reuse an earlier result. Errors, images and intermediate Code Mode values retain their original output.

In `agent-mutations`, `recentEvents` controls the number of visible history entries searched (default 128, range 1–4096). `minSavedBytes` sets the minimum reduction (default 256, range 1–1048576). The following switches default to true. `verifyWrites` reports the existing byte check after native writes and edits. `batchHints` suggests grouping independent reads and deterministic Code Mode calls. `preservePrefix` selects only the newest eligible replacements needed to relieve measured pressure. The [observation decision](../../.agents/notes/implemented/architecture/2026-12-13-native-agent-mutations.md) describes how references survive compaction.

### Tool-result pruning

Standard, Code and Cordis select `hydra-native:tool-result-pruner` by default. Minimal and Chat omit it. Disabling the provider through the plugin inventory takes effect across presets after restart. The global `compaction-tool-result-pruner` settings accept `thresholdChars` (default `8192`), `headChars` (`4096`) and `tailChars` (`1024`). Counts are nonnegative safe integers, the threshold is positive, and the head, fixed omission marker and tail must fit within it. Invalid startup settings fail before model I/O. Rejected edits preserve the saved document.

An authored preset selects the same provider using the native module with `tools: []` or either package name, `@deepseek-ai/dsh-compaction-tool-result-pruner` or `@hydraharness/harness-compaction-tool-result-pruner`. Empty configuration follows the current global budgets. An explicit preset budget uses independent defaults for omitted fields. Repeated declarations in one preset fail composition.

The pass runs only after automatic pressure or provider context overflow qualifies. It retains bounded Unicode code-point prefixes and suffixes, rich-block order and complete result metadata. The original remains in the log. Each replacement and its adjacent `compaction/prune` shadow price share one synced append. The latest Browser snapshot per tab is retained unless that result failed. Cancellation stops between committed pairs.

Pressure is remeasured after pruning and can avoid a summary call. Overflow recovery can retry after a durable prune even when later summarization fails; its existing budget and cancellation still apply. Manual `/compact` keeps its separate summary path. The [native pruning decision](../../.agents/notes/implemented/architecture/2026-12-10-native-tool-result-pruning.md), [executable fixture](tests/fixtures/host-pruner.rs) and [application snapshot](tests/snapshots/native-tool-result-pruning.json) cover persistence and replay. Character budgets and grapheme limitations follow the [canonical pruner](../../packages/compaction/compaction-tool-result-pruner/README.md).

### Token usage and context measurement

Completions, Responses, Anthropic and ChatGPT SSE/WebSocket routes record supplied usage in committed chunks and finalized assistant metadata. Counts separate uncached input, cache reads, cache writes and output; reasoning is included in output. Completions requests ask for streaming usage by default; set `compat.supportsUsageInStreaming: false` on a route that rejects that request option. Missing provider usage remains absent.

History, inspected listings and live Web projections expose `tokenUsage`, `modelTokenUsage`, `dailyTokenUsage`, `contextPressure` and `contextBreakdown`. Repeated samples replace one turn/step's prior counts. [Settings → Usage](../../.agents/notes/implemented/architecture/2026-12-15-usage-dashboard.md) assigns that step to the Host's local calendar day of its last usage sample. Undated counts remain in all-time totals. Usage totals include the complete log. Pressure and composition follow its selected version. Public pressure is the last reported prompt size plus subsequent heuristic surface movement. Compaction anchors usage to the committed surface immediately before the assistant message and the estimated assistant output. A matching route prices both the saved input and current surface. An insufficient report falls back to the full estimate. Attempts without finalized output create no anchor. Auxiliary summary usage stays in its summary record and is excluded from conversation-step totals. The [native meter decision](../../.agents/notes/implemented/architecture/2026-12-10-native-token-usage-and-context-meter.md) and [executable fixture](tests/fixtures/host-token-usage.rs) own staging, replay validation and remaining file-pricing limitations.

### Model call diagnostics

The enabled-by-default `hydra-native:model-call-log` provider records `llm/call-start`, optional `llm/call-first-output` and `llm/call-end` for each consumed model stream. Conversation calls carry their turn and step; auxiliary summaries carry `compaction` purpose without conversation coordinates. Records contain the selected route, input counts, advertised tool names, call settings, monotonic timing, usage and completed requested tool ids/names. Prompt text, model output, tool arguments and credential values are excluded. Diagnostics neither execute tools nor contribute to conversation token totals.

Disable or enable the provider live in **Settings → Plugins → Plugins**. A call already being observed finishes its records after disablement. Cancellation and consumer failures close the observation when storage is available; a process crash can leave an orphan start. SDK notifications and Web events publish committed records. History validates references and timing across the complete log, independently of its selected transcript version, and rejects malformed complete records without repairing them. The [native observation decision](../../.agents/notes/implemented/architecture/2026-12-10-native-model-call-diagnostics.md), [executable fixture](tests/fixtures/host-call-log.rs) and [application snapshot](tests/snapshots/native-model-call-log.json) define the native integration. Auxiliary HTTP attribution and purpose-specific reasoning require separate adapter support.

### ChatGPT device accounts

The `llm-account-auth/chatgpt` authorization flow offers **Sign in with ChatGPT (device code)** through the existing RPCs. Begin publishes a verification URL and user code; the Host polls until authorization, cancellation or the login deadline. This requires device-code availability for the provider/account. Grants stay in the existing version-one account pool. Repeated login updates the same account/user identity, while users sharing a workspace retain separate accounts. Account-specific logout preserves the other identities. No browser or Node process is launched by the Host.

**Settings → Accounts → DeepSeek Account** opens browser sign-in through the native authorization service. The Host verifies the browser callback on a private loopback listener and stores the issuer-bound grant in the local credential store. Signing out removes the local grant, cancels account request work and starts Platform logout. The separate `deepseek-account` model provider uses the signed-in account's catalog and sends account authentication only to the configured inference origin. The `llm-deepseek-account` settings section accepts `modelOverrides` by model ID. API-key requests use `deepseek-official` and its own settings. [DeepSeek account protocol](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/account/deepseek-account/src/protocol.ts)

The signed-in account loads its Platform profile and its recharge and bonus wallets independently. Wallet balances keep the Platform decimal strings, and the usage and top-up links use the configured Platform origin. Account notices arrive from the configured Harness origin. They use the language selected in the client, and explicit dismissal is reported separately from expiry. The service's next-poll duration controls successful polls. `deepseek-account.notificationPollIntervalMs` controls the fallback delay, with a ten-minute default. Changing the active grant ends the current account reads and notification queue.

The global picker refreshes the DeepSeek account catalog when that account is the default. The session picker uses its current or saved selection, falling back to the default. Other providers can open either picker without waiting for an unrelated account listing. Explicit account discovery remains available. The first account model listing read starts periodic refresh. `llm-deepseek-account.modelsMaxAgeMs` defaults to ten minutes. A value of zero refreshes on demand. When a refresh runs, the existing catalog stays available until its replacement is accepted. Signing out invalidates the account catalog. `llm-deepseek-account.enabled` defaults to true. Disabling it removes account models and stops listing refreshes while keeping the account identity and model overrides. The directory retains the dormant provider for restoration through Models settings. API-key access remains independent.

`authorization.usage` refreshes an expired credential under the shared record lock and fetches only the selected account's provider-reported usage. Concurrent requests reuse the committed replacement; independent credential reads continue during refresh. Refresh retains account ids, labels and extra credential fields. New credentials bind the issuer URL, usage URL and public client id in `hydraNativeAuth`; changing any of them requires another sign-in before sending a saved token. Legacy unscoped ChatGPT records are accepted with the default OpenAI endpoints and client only. Tokens, device identifiers and raw errors never enter public state or chat history. Account inventories are limited to 256 entries; oversized records fail without truncation.

The native `authorization.chatgpt` settings expose `issuerURL`, `usageURL`, `clientId`, `loginTimeoutMs`, `requestTimeoutMs` and `usageTimeoutMs`. Defaults use OpenAI's public client and endpoints, a fifteen-minute login limit, and fifteen-second request and overall usage limits. Request timeouts must be at most thirty seconds. URLs require HTTPS or loopback HTTP without userinfo, query or fragment; redirects are refused. Model profiles are configured separately. Browser-callback login and other account providers require additional ports. The [Rust account decision](../../.agents/notes/implemented/architecture/2026-12-09-account-device-authorization.md) owns lifecycle and storage details; its [local-issuer fixture](tests/fixtures/host-account-oauth.rs) does not establish real consent or model entitlement.

A saved `llm-account-auth.providers.chatgpt` profile enables Codex SSE and WebSocket through the common native chat driver. An empty profile uses the installed Codex model catalog; `models` can select explicit ids, names, capacities, modalities and endpoints. `maxTokens` describes output capacity and does not send an output token cap. Optional `endpoint`, `reasoning`, `cacheRetention`, `transport`, `timeoutMs`, `streamIdleTimeoutMs` and `websocketConnectTimeoutMs` control requests. Transport accepts `sse`, `websocket`, `websocket-cached` or `auto`. Defaults retain a per-session prompt cache key, a five-minute overall request deadline, a five-minute stream/connection idle deadline and a fifteen-second connection deadline. `retryPolicy` uses [shared request recovery](#model-request-recovery). Explicit output caps and other unsupported controls fail before provider work.

Generation rotates the saved account pool. A failed account can advance only before any text, reasoning or tool update reaches the chat. Refresh and all attempts share the request deadline. Each request reconstructs canonical text and tool history without replaying account-specific opaque state. Fetch uses the first saved account and the saved endpoint; draft transport overrides are refused. Hidden or disabled live models are omitted, and Fetch does not test generation entitlement. Auto tries WebSocket with canonical continuation caching. Transport failures can fall back to SSE before a provider event; API and protocol errors remain failures for shared policy to handle. The [Rust model decision](../../.agents/notes/implemented/architecture/2026-12-09-chatgpt-model-requests.md) owns account selection and replay; account media requires additional ports.

WebSocket reuse binds the session, endpoint, model, account identity and current token. Plain `websocket` sends full canonical input; `websocket-cached` and `auto` send a delta only when the previous canonical output and all other request fields match. A missing continuation reconnects once with full history. A connection-limit rejection has one reconnect before HTTP fallback. Setting `cacheRetention: none` disables socket/context reuse and the prompt-cache key; each WebSocket still receives a fresh request id. Enabled prompt-cache and session headers use the first 64 characters of the session id. Shutdown drains readers and expiry tasks. Native TLS validates the peer through the platform trust store.

### Managed MCP connections

Open **Settings → Plugins → MCP** in the global scope to see your servers and the servers supplied by installed plugins. Search by plugin or server name. Choose **Refresh MCP servers** to read connection status again. Expand **Tools and permissions** to review or change a plugin server's tool approvals.

Claude and Codex plugins can supply stdio and Streamable HTTP servers. After installation, enable the plugin and each server you want to use. For a server that declares OAuth, choose **Manage sign-in** and connect the matching plugin account. Two plugins can use the same server name and keep separate grants. Disabling a server removes its account from the active list. Sign out first if you want to remove the saved grant.

The [importer](src/host_imported_mcp.rs) accepts public OAuth clients and dynamic registration when the requested resource matches the endpoint. It leaves servers that require client secrets, fixed callbacks, a different resource path, unsupported tool filters or ambient environment access disconnected. The MCP page explains the restriction. Other plugin features remain available. [Plugin MCP design](../../.agents/notes/implemented/architecture/2026-12-15-imported-mcp-management.md)

**Settings → Plugins → Connector accounts** follows the current CLI and MCP accounts for the local profile. Open Hydra windows receive changes as they happen, including sign-in progress and removal. Reconnecting retrieves the current account list. Closing one window releases its subscription while the Host continues any account operation. The browser that started a sign-in owns its authorization link. [Account stream design](../../.agents/notes/implemented/architecture/2026-12-12-native-connector-account-watch.md)

When an MCP server reports insufficient permissions, its account shows **Reconnect required**. Choose **Grant additional access**, then **Continue sign-in** to open provider consent for the current permissions and the additional scopes requested by the server. The Host retains the previous grant until the provider returns a grant that covers the request. A rejected or expired grant and a binding change also surface a reconnect action. The current authorization state applies across Agent presets. [MCP authorization design](../../.agents/notes/implemented/architecture/2026-12-12-native-mcp-oauth.md)

Open **Settings → Plugins → MCP → Your MCP servers** in a local Hydra window to add, edit, enable, or remove user-defined servers. Choose a project in **Settings scope** and choose **Workspace file** to edit its shared or personal definitions. The editor displays environment and header names and conceals their values and endpoint query parameters. It preserves saved credentials when the corresponding fields are omitted. Each record uses the [existing server fields](../../packages/mcp/mcp-registry/README.md) for `stdio` or `streamable-http`.

For a profile-level Streamable HTTP server, choose **OAuth sign-in** under **Authentication**, save and enable the server, then select **Connect** under **Settings → Plugins → Connector accounts**. Use a unique `oauth.credentialKey` in the form `mcp-client/<id>`. Set `clientId` for a pre-registered public client or leave it empty for dynamic registration. Set `scope` to request explicit scopes. The defaults for `requestTimeoutMs` and `authorizationTimeoutMs` are 10,000 and 600,000. Selecting OAuth replaces the server's saved static bearer configuration. The same authorized server is available to all Agent presets that select MCP.

The native Host stores MCP grants and dynamically registered clients in the profile's private credential document. Reauthorization replaces the grant after a successful exchange. Signing out removes the local grant and closes its connections. The registration can be reused with the same callback URI. An expired or rejected bearer can refresh without a browser. Profile grants are bound to the configured server name, endpoint and OAuth options. [MCP authorization decision](../../.agents/notes/implemented/architecture/2026-12-12-native-mcp-oauth.md)

Enable the named Linear or Notion connector in the profile's `settings.yaml`, then restart the Host. Its account appears under **Settings → Plugins → Connector accounts**. Omit a connector entry to disable its account and tools. Its saved grant remains available when the same connector is enabled again.

```yaml
mcp-connectors:
  linear: {}
  notion:
    toolLoading: eager
```

Both connectors reserve their server names and credential keys in the shared MCP runtime. Linear defaults to `https://mcp.linear.app/mcp` and Notion to `https://mcp.notion.com/mcp`. Set `url` to override an endpoint. The default `on-demand` mode lists a connector's tools for the Agent and offers its named loader, such as `mcp__linear__load_tools`. Loaded selections apply to the current turn. In `eager` mode, available tools appear in the first model request. All presets with MCP access use the same connector grants and transport. [DeepSeek Linear adapter](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/connector/linear/src/index.ts) [DeepSeek Notion adapter](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/connector/notion/src/index.ts)

The Host connects to enabled servers on demand. `capability_search` returns up to six matching names and descriptions. `capability_load` takes exact names from an earlier step of the current turn and adds up to twelve selected schemas to later requests. `capability_unload` removes schemas, and `capability_status` reports the current step's selection. The turn releases its discoveries and selections when it ends. Removing or replacing a server or revoking its workspace trust invalidates pending calls tied to that instance.

The native preview reads installed Codex, Claude and portable bundles from the [existing version-one plugin registry and cache](../../packages/host/plugin-runtime/README.md). **Settings → Plugins → MCP** controls each imported server and its tools independently of bundle enablement. Enabling a server connects it and discovers its tools. Saved enabled servers otherwise connect on demand. Plugin enablement, server enablement and per-tool `ask`, `allow` or `deny` choices survive restart. An explicit `allow` permits that tool without an interactive prompt, including Headless. A conflicting raw-name and public-name policy uses the more restrictive choice, and saving a choice replaces equivalent keys.

Imported MCP processes share the native transport and tool dispatcher with user-managed servers, with separate ownership. Disabling a bundle or server retires its connections and waits for shutdown. Changing the bundle bytes or policy closes pending approvals and invalidates loaded tools. A policy-only change preserves an idle connection and stops an active call. Damaged bundles remain inactive and can be disabled. External process confinement at the operating-system level is still required for restricted plugin permissions.

In **Settings → Plugins → Marketplace**, choose **Add marketplace** and select **Anthropic** or **Codex** to fill in the public repository. You can also enter a local folder, GitHub repository or credential-free HTTPS Git URL. Remote sources require Git on PATH. Saving a source reads the [Claude and Codex catalogs](../../packages/host/plugin-runtime/README.md) and stores its location under `plugin-marketplaces.sources` in `settings.yaml`. A failed source stays visible alongside available sources.

Choose **Install plugin** to select a catalog entry, then review the installed bundle in **Plugins**. A listed source descriptor can point to a bundle that requires unsupported components. Installation validates the bundle before publishing it. New plugins and MCP servers start disabled. Re-enabling a marketplace enables its installed plugins. Removing the source unregisters them and leaves their private data and cached files on disk. Only local clients can manage marketplaces.

Imported skills use the same picker, discovery tools and logged instruction delivery as local skills. Their source-qualified names match the Node importer. A unique short name resolves only when no native or canonical name owns it; ambiguous imported aliases require a qualified name. Declared skill paths, invocation controls and `agents/openai.yaml` policy are validated before enablement and rechecked when loading. Changing a document's name or disabling its bundle makes the old selection unavailable. The local-skill provider switch does not disable imported skills.

Imported commands are root `commands/*.toml` or `commands/*.md` files. TOML wins over a same-name Markdown file. Native commands and earlier registry entries retain their names. The command replaces `{{args}}`, `$ARGUMENTS` and positional `$1`, `$2`, … in its prompt; it never executes that text as a shell command. The Host commits its command lifecycle and plugin-sourced inbox message together. An accepted follow-up stays in the durable queue if the bundle is subsequently disabled. Enabling or disabling a bundle invalidates the live skill and command menus. Authored command paths and external file-watcher invalidation require additional ports.

Local skills use the [existing frontmatter format](../../packages/skill/skill-filesystem/README.md). The Host checks the project's `.hydra/skills` and `.agents/skills`, the preview profile's `skills` directory, `HYDRA_AGENTS_HOME/skills` or the user's `.agents/skills`, and an optional `HYDRA_BUNDLED_SKILL_DIR`, in that order. The first valid definition for a name wins. Direct `/name` invocations respect `user-invocable`. Model discovery, exact loads, and automatic selection respect `disable-model-invocation`. Search returns up to five summaries. Selected instructions are reread before use and saved in the session. The Web composer uses `skill.list`; reload it after changing catalog metadata. Other custom providers and filesystem watchers still require migration.

MCP model content preserves text and image order. Text-like runs join with newlines; supported images require an image-capable calling model and batch admission into the attachment store. Refused images, audio and embedded resources produce visible diagnostic text. Code Mode separately receives supported MCP `content` and `structuredContent`; raw image payloads do not replace durable model references. Ordinary replies retain the 32 KiB Host limit; image-bearing replies use the attachment prompt budget. The typed MCP parser rejects malformed or unrecognized wire blocks. [Native result projection](../../.agents/notes/implemented/architecture/2026-12-10-native-mcp-result-projection.md) describes storage and execution ownership.

### Command hooks

In **Settings → Plugins → Hooks**, select **Add hooks**, choose **Claude Code** or **Codex** and paste a hook map or enter an absolute JSON file path. Save and enable the record. The native Host keeps global records under `hooks.records` in the profile's `settings.yaml`. A file record runs the current definitions at that path. Only use files and commands you trust. Hook commands run with the Host user's permissions in the session workspace and receive the event as JSON on stdin.

For a marketplace plugin, inspect its files and select **Review and trust hooks**. Both plugin enablement and hook trust are required. Selecting **Untrust hooks** leaves other plugin capabilities available. Changing hook definitions or installing a new version through the native Host requires review again. Imported hook commands can use `PLUGIN_ROOT`, `CLAUDE_PLUGIN_ROOT`, `PLUGIN_DATA` and `CLAUDE_PLUGIN_DATA`. Hook trust grants no tool or MCP approval.

For example, this record blocks a matching tool before dispatch. Exit code 2 blocks the action. An optional message on stderr supplies the reason.

```json
{
  "hooks": {
    "PreToolUse": [
      { "matcher": "^write$", "hooks": [{ "type": "command", "command": "exit 2" }] }
    ]
  }
}
```

The [native runner](src/host_hooks.rs) supports synchronous command handlers. `SessionStart`, `SubagentStart`, `UserPromptSubmit` and `PostToolUse` can supply context. Prompt denial keeps that step's input out of the model history. `PreToolUse` can deny a call or request Claude-style approval. `PostToolUse` can replace a result with feedback after execution. A blocking `Stop` can request one more step per turn. `SubagentStop` observes normal completion. Rust regular expressions exclude lookaround and backreferences. New handlers become available on the next turn. Disabling or revoking a hook prevents subsequent launches. Timeouts, cancellation and truncated output are recorded separately and partial output never grants approval.

### Native plugin composition

**Settings → Plugins → Plugins** lists the built-in providers registered by the [native Host](src/host_native_plugins.rs). Its required runtime keeps conversations, transports, persistence and policy available. Tool providers can be enabled or disabled for the next Host start. Save records the desired state in `plugins.enabled`, preserves other module choices, and reports **Restart required** until the running composition matches it. Reverting a pending choice removes that restart requirement. The [model retry](#model-request-recovery), [model call diagnostics](#model-call-diagnostics) and `hydra-native:repeat-tool-reminder` providers apply their selections live.

Message feedback, session log export, suggested prompts and DeepSeek chat import also apply immediately. Local Hydra windows receive the active Web plugin list and update their controls without reloading. Opening a new window uses the same list. The four providers share the Host registry across Agent presets. Changing their entries in the profile's `settings.yaml` applies after validation. `plugins.reloadIntervalMs` defaults to 500 and accepts 50 through 60,000 milliseconds. Setting it to zero stops file observation until the next Host start. Changes made through **Settings** continue to apply immediately. [Native Web plugin graph](../../.agents/notes/implemented/architecture/2026-12-12-native-web-plugin-graph.md)

For development, set `plugins.clientBundlePollMs` in the profile's `settings.yaml` to poll a writable Web distribution for rebuilt client bundles. The Host reads this option at startup. It defaults to zero and accepts polling intervals of 50 through 60,000 milliseconds. The build writes each bundle to its declared `plugins/<package>/client.js` path. The Host publishes a stable replacement to existing windows, and a new window uses its revised URL from the same catalog. The module loader bootstrap itself takes effect when a page opens or reloads. [Native Web plugin graph](../../.agents/notes/implemented/architecture/2026-12-12-native-web-plugin-graph.md)

These built-in providers use the existing `core` plugin semantics. Every valid Agent preset, including an authored preset, uses the same registry in a running Host. The registry owns one entry per native plugin ID. An Agent preset selects registrations and settings for its session. The permission preset sets the sandbox and approval policy for that session. The compiler rejects two active declarations of the same tool name, including a package alias and its native registration. Individual MCP servers, imported bundles and WASM manifests retain their own controls.

### Web session messages

Enable `hydra-native:session-control` in **Settings → Plugins** and restart the Host to offer `session_send_message` in Standard, PTC, Minimal and Cordis. An authored preset selects the same registration with `name: hydra-native:session-control` and `config: {tools: [session_send_message]}`. The model calls the tool directly in PTC mode.

The tool takes a target session ID and a nonblank message. It returns `message_id` after the target inbox accepts the message. An active target receives it at the next step. An idle target can start a turn, including after the Host restores it from disk. Archived sessions, the calling session, and subagent-owned sessions are refused.

### Action Cards

An ordinary Web session can show one Action Card below a completed answer. The answer's fenced `action-card` proposal supplies the title and description. **Not now** records a dismissal. A plugin recommendation can enable a listed native plugin through the same settings used by the Plugins page. The card shows when a restart is required. Each decision is reported in the next ordinary model request.

**Settings → General → Personalized recommendations** controls whether the model can discover and load the `official-plugins` skill. Previously offered cards keep their controls. Connector installation and personalized-page creation require separate implementations.

### Workspace file reads and observations

The loopback Web Host resolves `sessionId` from the requested live or stored Session. Requests stay inside that Session's workspace and use confined handles. They leave Agents and transcript bodies untouched. Responses use an opaque file version so callers can discard pages or byte windows from an older file generation.

All routes below use `GET` with same-origin loopback request checks. File and directory routes take `sessionId` and `path`.

| Route | Result |
|---|---|
| `/api/workspace-files.stat` | Absolute file path, version and byte count. |
| `/api/workspace-files.read` | UTF-8 line page with 1-based `offset` and optional `limit`. |
| `/api/workspace-files.readBytes` | Raw file or byte window. An optional `baseFile` resolves a relative target from the base file's directory. |
| `/api/workspace-files.list` | Bounded listing of a directory's direct children. Use `.` for the root. |
| `/api/workspace-files.follow` | Snapshot-first NDJSON of regular-file metadata and availability changes. |
| `/api/workspace-files.followDirectory` | Snapshot-first NDJSON of changes to a directory's direct entries. |
| `/api/workspace-files.search` | Bounded name or relative-path matches rooted at the Session workspace. Takes `sessionId` and `query`, with optional repeated `excludedPath`, `includeHidden` and `respectGitignore`. |

For a byte window, supply `offset` and `length` or `window=true`. Byte offsets start at zero. Byte responses use `application/octet-stream` and carry URL-safe base64 JSON metadata in `X-Hydra-Workspace-File`. Both content routes compare metadata on the opened handle before and after the read. Deliverables provides a text preview with paged navigation and refresh on a new resource version.

The `api-proxy` workspace-file settings own limits for pages, byte windows, whole files, listings, search and concurrent requests. Defaults are 5,000 lines, 2 MiB per text page or byte window, 32 MiB per whole file and 2,000 directory entries. Observations poll every 500 ms by default. Closing a response cancels its work and releases its observation. Search uses the trusted `HYDRA_RIPGREP` override or a discovered Host executable and keeps ripgrep's ignore rules. [Decision](../../.agents/notes/implemented/architecture/2026-12-11-native-workspace-content.md)

### Session working directory

`session.workingDirectory` reads the selected directory and saved project directory from a Session ID. The local Web call `session.setWorkingDirectory` takes the Session ID and an absolute `cwd` within that saved project. A change is recorded as `workspace-root/change`, and the Session receives a notice with the previous and selected paths. On a new request, a missing selected directory restores the saved project when it is available.

The shared `hydra-native:working-directory-context` effect supplies the validated working directory to every Agent preset as a durable user-role context snapshot. An identical retained snapshot is reused. If the saved project is unavailable, the request returns `WORKING_DIRECTORY_UNAVAILABLE` before model dispatch. New shell processes and relative file tool paths use the selected directory within the original workspace grant. Existing shell processes keep their own directories. [Working directory decision](../../.agents/notes/implemented/architecture/2026-12-11-native-working-directory-context.md)

### Browser device presence

`hydra-native:device-hub` owns directory reads, live presence and browser reports. The local HTTP issuer requires a matching Origin and a loopback peer and issues a directory bearer. HTTPS requests use the admitted owner browser cookie and durable Web Auth membership. A recognized browser profile can share a row across independent logins, with separate presence leases for each tab. [Local Device Hub](../../.agents/notes/implemented/architecture/2026-12-11-native-device-hub.md) [HTTPS Device Hub](../../.agents/notes/implemented/architecture/2026-12-12-native-https-device-hub.md)

The private `device-hub` settings are read when the Host starts. Defaults retain 256 unbound device rows, admit up to 512 connections, expire unused local bearer credentials after 24 hours and request a 2-second client polling interval. `browserProfileRecognition` controls new profile associations.

### DeepSeek chat import

In Settings → General → Data management, choose Import DeepSeek chats. Select a registered workspace and either an export-format v3 ZIP or the signed-in DeepSeek account. The native Host imports the chosen message branch as a resumable Session and keeps its title, timestamps, reasoning, archived web calls and supported images. A second import creates new Sessions. Cancelling retains committed Sessions.

The private `deepseek-chat-import` settings default to 1,000 Sessions, a 5 GiB archive, a 256 MiB per-entry limit and an 80-byte title. The Host stages archives under the profile cache. Both source routes require the local Web owner and share one import slot across presets. [DeepSeek import decision](../../.agents/notes/implemented/feature/2026-12-11-native-deepseek-chat-import.md)

### CLI connector accounts

The default-enabled `hydra-native:cli-accounts` plugin loads registered vendor accounts from the private `cli-accounts` Host settings at startup. A populated profile exposes **Settings → Plugins → Connector accounts** on the local Web surface. Each connector owns its vendor credentials and defines which operations the local page may start. Operation calls supply registration IDs. The profile supplies the executable and its fixed argument list.

Set `commandTimeoutMs` to configure the normal command deadline, which defaults to 30 seconds. The `accounts` list defaults to empty. Each record has a unique `id` and `packageName`, display `title` and optional `hint`, `program`, a platform-local absolute `executable`, optional `scripts`, optional HTTPS `authorizationHosts`, and an `operations` map. `check` is required. A result of `type: exit-codes` maps two distinct exit codes to connected and disconnected. A `type: json` operation accepts a final JSON state line with `state: connected` or `state: disconnected`. Other operations default to `type: unchanged`.

```yaml
cli-accounts:
  accounts:
    - id: vendor
      packageName: '@example/vendor'
      title: Vendor account
      program: vendor-cli
      executable: C:/Vendor/vendor.exe
      authorizationHosts: [vendor.example]
      operations:
        check:
          label: Check status
          args: [auth, status]
          result: {type: exit-codes, connected: 0, disconnected: 1}
        connect:
          label: Connect
          args: [auth, login]
          waitForUser: true
          cancellable: true
```

The Host runs one operation per account, limits stdout to 1 MiB, and gives `waitForUser` operations up to ten minutes. A running operation can offer a standalone HTTPS URL or a JSON line with `authorizationUrl`. The Host accepts only allowed domains and their subdomains. The initiating tab can open the link explicitly while the operation remains active. Cancellation settles after process-tree cleanup, and Host shutdown waits for every active operation. Status responses expose operation names and typed failure codes. Keep credentials in the vendor CLI's credential store.

The Session records a required context snapshot when the available CLI paths change. Reloading or switching presets keeps the same registration. CLI account configuration changes take effect at Host restart. The Connector accounts tab also displays managed MCP accounts. [MCP connections](#managed-mcp-connections) [CLI account decision](../../.agents/notes/implemented/architecture/2026-12-11-native-cli-connector-accounts.md)

#### WeCom connector

Set `cli-accounts.wecom` to enable the typed WeCom adapter. Set `binDir` to the absolute directory containing an installed `wecom-cli.exe` on Windows or `wecom-cli` on Unix. The default directory is `$HYDRA_HOME/connectors/wecom/bin`. The adapter targets the CLI used by [DeepSeek's WeCom plugin](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/connector/wecom/README.md). Native release packages require the vendor executable to be supplied separately.

The configured account appears under **Settings → Plugins → Connector accounts**. Check status reads the authorization reported by `wecom-cli auth show`. Connect offers the QR-code page through the same local Host operation and reads status again before acknowledging the connection. Replacing a connected bot requires confirmation. The CLI manages the bot credentials shared with the user's terminal.

The Host prepares the pinned guide set under its private cache and makes the `wecom` skill and CLI path available after preparation. Set `skillsDir` to an absolute, trusted repository-style root with `skills/wecomcli-shared/SKILL.md` to use local guides. The `wecom` skill indexes those guides and explains how to read their text through the existing skill tool. [WeCom decision](../../.agents/notes/implemented/feature/2026-12-11-native-wecom-connector.md)

#### Feishu connector

Set `cli-accounts.feishu` to enable the typed Feishu adapter. An empty object selects the managed Lark CLI 1.0.100 for the Host platform. The Host checks the public release archive and the executable against pinned SHA-256 digests before publishing them in the private cache. Set `binDir` to an absolute directory containing `lark-cli.exe` on Windows or `lark-cli` on Unix to use a locally installed CLI.

In **Settings → Plugins → Connector accounts**, link an application, sign in to its user account, then verify the account the CLI reports. A partial-permission completion succeeds only when the post-login check confirms the same user identity. Replace application and Sign out require confirmation. The CLI keeps its credentials in its own configuration. The Host's account view shows the linked App ID and the verified display name supplied by the CLI.

Once the CLI is available, the existing skill catalog lists `feishu` and the Session can record the absolute CLI path. Feishu's subguides are embedded in the CLI and the entry skill describes how to read them. [Feishu decision](../../.agents/notes/implemented/feature/2026-12-11-native-feishu-connector.md)

### Native Host directory interaction

The private `host-actions` settings select `kind: auto`, `native` or `browse` once at boot; `maxEntries` defaults to 1000. Auto selects native on Windows/macOS for a `127.0.0.1` bind without SSH markers. Linux additionally requires a display and supported chooser outside the Desktop WSL route. Remote or SSH Hosts use browse; select `kind: browse` explicitly for headless Windows. Selection stays fixed until restart. The package keeps both pinned picker bundles and their validated `native-surfaces.json` metadata inside `web-dist`, then boots exactly one client matching the Host's interaction.

`host.listDirectory` and `host.createDirectory` browse and create directories with the Host account's filesystem privileges, independently of model sandbox policy. Their trusted Host carrier supports remote clients. `host.pickDirectory` and `host.openPath` require loopback access with same-origin request metadata. Picking returns one directory or silent cancellation; opening hands an existing target to the platform opener. An RPC for the inactive picker kind fails explicitly.

Caller cancellation and Host shutdown cancel and await owned operations, including the Windows chooser child. A failed native picker does not switch to browse during the request. OS directory collation can differ from Node's ICU ordering. The [native directory interaction decision](../../.agents/notes/implemented/architecture/2026-12-10-native-host-directory-interaction.md) owns detection, path handling, metadata integrity and platform limits.

### Native personalization, instructions and memories

Personalization settings offer `friendly`, `pragmatic` (default) and `none`. A chat's used tone and memory policy are pinned in its log. Custom-instruction editing targets `$HYDRA_HOME/AGENTS.md` or the workspace's shared `.hydra/AGENTS.md` and local `.hydra/AGENTS.local.md`. Writes accept at most 65,536 UTF-8 bytes and support SHA-256 compare-and-swap revisions. The four document and memory RPCs (`settings.readInstructions`, `settings.writeInstructions`, `settings.listMemories`, `settings.removeMemory`) require loopback access with same-origin request metadata.

`memory.enabled` defaults to false. Explicit `/memories` commands control the chat's use/save policies and accept or remove local entries; enabling saving never authorizes automatic model acceptance. Accepted text is bounded and secret-pattern redacted before private storage. Command intent is logged before writing, while raw memory command arguments are omitted from the command record. Recall enters model context as logged, untrusted background. Memories are shared by chats under the same Hydra home.

Instructions enter the log before model requests and refresh at request boundaries, after successful filesystem calls including nested Code Mode, and from explicit Shell `changed_paths` hints. Compaction can trigger a new visible baseline. File touches add nested instructions only when their resolved parent lies within the active working directory. Instruction links must resolve inside their allowed root. Projectless Web chats and project roots blocked by private-storage containment, including ancestors of the Host home, receive global instructions only. Bounded rescanning has no warm provider-version cache, and performance parity is unproven. The [native personalization decision](../../.agents/notes/implemented/architecture/2026-12-10-native-personalization-context.md) and [canonical instruction loader](../../packages/context/agent-instructions/README.md) own precedence, budgets, refresh and remaining differences.

### Native Agent continuation and goals

The native Agent continues until model completion, cancellation or failure, without a fixed step cap. `repeat-tool-reminder` adds durable advisory context for identical repeated tool calls; its `thresholds`, `include`, `exclude` and `argumentsPreviewChars` settings control when and where advice appears. It does not stop the Agent.

`get_goal`, `create_goal` and `update_goal` manage one persisted completion objective per session. Updates require the current goal ID and revision. The Goal UI supports creation, editing, pause, resume and clear. Autonomous rounds honor queued human input, cancellation and `goal.defaultMaxGoalRounds` (256 by default); reaching the limit blocks the goal. Cancelling active goal work pauses it. Restored active goals remain disarmed until an explicit successful resume. Headless and ACP wait for pending continuation decisions before returning.

Standard, Code and Cordis chats expose `/goal`, `/goal <objective>`, `/goal edit <objective>`, `/goal pause`, `/goal resume`, and `/goal clear` while the native goal provider is enabled. The command records its result in chat history. Objective creation and editing can include composer images. Those images enter ordinary user history ahead of the next automatic goal round. The selected model must accept images. Authored presets select the command with `@deepseek-ai/dsh-command-goal`, `@hydraharness/harness-command-goal` or `hydra-native:goal` with `tools: []`. Selecting the command alone grants no model tools. Repeated selections fail composition.

Goal tools require an admitted direct human request or the matching admitted goal round on the live Agent; subagents cannot acquire this authority through arguments. `tool-goal.blockedAfterConsecutiveRounds` defaults to 3 for reporting a repeated obstruction. The [native continuation decision](../../.agents/notes/implemented/architecture/2026-12-10-native-agent-continuation.md) owns ordering and authority. Native JSON cannot preserve lone UTF-16 surrogates; previews truncate on Unicode scalar boundaries.

### Native questions and Plan mode

Standard and PTC chats can pause and ask the user through `ask_user_question`. A pending question returns when the Web client reconnects during the same turn. The user's selections or custom answer become a tool result in session history. Dismissing the question returns a tool error.

Set `tool-ask-user.mode` to `timed` for a preset that exposes `ask_user_question`. Both modes use the same tool and native plugin. The default mode is `legacy`. The timed wait defaults to 120 seconds, accepts a per-call `timeout` in seconds, and waits indefinitely when the value is `-1`. After the agent continues, reopen its question from the tool row to submit a reply in the same Web chat. Outstanding timed questions are restored from session history after a restart.

Standard, Code and Cordis select `hydra-native:plan-mode`. An authored preset can include the same provider. Chat and Minimal omit both native `/plan` and `/goal`. The command list and execution use the live Agent’s selected composition. Editing a preset affects new selections and cold restores. [Command selection and replay](tests/fixtures/host-preset-commands.rs)

Use `/plan` to switch modes and optionally include text or images. Once the session first enters Plan mode, the agent can use `exit_plan_mode` to present a plan for review. Approval lets the agent proceed. Feedback keeps Plan mode active and returns the requested changes to the agent. Dismissal ends the current turn with Plan mode still active. The `plan-mode.section` setting controls the planning guidance.

### Native session ZIP and feedback

Use `/export` to download a ZIP containing the session transcript and referenced local media. The download route can also include descendants. Set `api-proxy.sessionExportCompressionLevel` from 0 through 9. The Host reads `api-proxy.sessionExportMaxConcurrent` on startup, with a default of four concurrent exports.

Use `/feedback` to record session feedback. The message actions also support ratings, categories and notes. The Host saves feedback in the session log and keeps it out of model input. [Local feedback and diagnostics](../../.agents/notes/implemented/architecture/2026-12-12-native-retire-outbound-collectors.md) remain available in the Rust Host. The Host has no feedback or Desktop analytics exporter.

### Shared GPU frames on Windows

The Windows Desktop registers `hydra-native:shared-texture` when it launches the Host with the private Browser pipe. Changes take effect at restart. One native Host consumer can [claim the service](src/host_shared_texture.rs) across all Agent and permission presets. A compatible WebView2 runtime, a hardware D3D11 adapter and an active [Client listener](../../packages/client/shared-texture/README.md) in the main window are required for presentation. Standalone Web, popouts and Browser tabs receive no frame bridge.

The producer submits an even-sized NV12 frame and optional JSON metadata. The sink accepts up to 128 outstanding frames. Delivery acknowledges receipt of a `VideoFrame`. Settlement follows the consumer's `release()` and WebView2 returning the underlying texture. A lost connection invalidates outstanding frames. The producer must reacquire its sink before sending new frames. [Ownership and platform limits](../../.agents/notes/implemented/architecture/2026-12-12-native-shared-texture.md)

On a Windows GPU machine, run `hydra-desktop.exe --smoke-shared-texture` from a native package with an isolated profile. This hidden window checks producer and listener exclusivity, the colors and metadata of two 16×16 frames, completion of both GPU reads and claim reuse. The Rust hardware tests require `--lib -- shared_texture --include-ignored` with the Desktop or Rust Host feature.

### Native MCP resources

When the session can access a configured MCP server, Standard and PTC can list its resources and URI templates or read a resource by URI. Omit the cursor to collect pages within the Host response limits. Supply a cursor to request one page. Tool text names the server and summarizes binary fields. Programmatic calls can inspect the canonical JSON, including binary fields.

### Native Workflow

Standard exposes `workflow` for JavaScript orchestration across child agents. The tool accepts a script, metadata and optional JSON arguments. Scripts can use `agent`, `parallel`, `pipeline`, `phase` and `log`. The child inherits the working directory and standing permissions captured at the start of the run. A child can return text or submit a structured result against the requested schema.

Set the engine's provider and limits in `workflow-ptc` and the tool name, result display limit and background option in `tool-workflow`. The bundled PTC preset omits the tool. An authored Agent can enable it explicitly. Background runs use the session's existing job list, `job_output` and `job_kill`. The job list displays the current phase. Script progress stays in a separate bounded job buffer.

### Ralph

Standard, Code and Cordis offer `ralph` when Workflow and Subagents are enabled. Ask explicitly for a Ralph loop to iterate on one objective with fresh agents. Each round shares the workspace and receives the previous structured report. It starts without the parent transcript. A completion report needs evidence. A blocker needs an explanation. A round limit leaves the result marked `budget-limited`. The parent should verify the reported outcome.

In `tool-ralph`, `subagentProvider` defaults to `spawn` and must select a fresh child provider. The foreground loop runs one child at a time. The lower of `maxRounds` (64 by default) and `workflow-ptc.maxTotalAgents` limits the run. The handoff and displayed result each default to 16,384 UTF-16 code units through `maxHandoffChars` and `maxResultChars`.

### Language server navigation

Set `HYDRA_LSP_COMMAND` in the Host environment to the absolute path of a trusted executable that accepts `--stdio`. Restart the Host. Standard and Code offer `lsp` when Files and workspace read access are available. Use only trusted workspaces and servers. The server runs with the current user's OS permissions. Hydra confines the input file to the session workspace and declines server requests to apply edits.

Each call starts a server for one saved `.ts`, `.tsx`, `.js` or `.jsx` file. Supply `file_path`, one-based `line` and `character` in UTF-16 coordinates, and one operation from `goToDefinition`, `findReferences`, `goToImplementation` and `hover`. References include the declaration. Workspace text limits and a 4 MiB protocol input limit apply. The server exits after the query. In `tool-lsp`, `timeoutMs` defaults to 60,000. `maxLocations` and `maxResultChars` limit the displayed result to 100 locations and 16,000 characters by default. Code Mode can inspect the structured result.

### Research limits

The Host applies `research-policy` to agent calls to `web_search`, `web_fetch` and Browser tools, including calls through Code Mode. All limits are optional. Set `maxSearchCalls`, `maxFetches`, `maxBrowserCalls`, `maxQueries` or `maxDurationMs` to positive integers. Each search counts distinct query strings within that call. The duration starts with the first admitted attempt and includes idle time.

The root session and its delegated agents share the limits across turns and restarts. Each admitted attempt records its owner, kind and query count in a local `research/charge` event before execution. Failed and cancelled attempts still count. An exhausted budget returns `RESEARCH_BUDGET_EXHAUSTED`. Provider-internal searches and settings probes fall outside this policy.

### Native time context

Standard and PTC append a clock reading to an eligible model step. The message records the sampled time, its numeric offset and IANA zone, the current turn's browser-zone policy and an elapsed duration. It remains in the session log and model history until compaction shadows it. The Web conversation shows it as a context disclosure.

Set `time-context.refreshIntervalMs` to change the default minimum interval of 600,000 milliseconds. Zero records a reading on every eligible step. Browser prompts and SDK prompts carry their own canonical zones. A unique zone in the current turn formats the reading and guides interpretation. Missing or conflicting zones ask the model to clarify. Set `time-context.timeZone` to choose the display fallback, which otherwise uses the Host process zone. The [native clock decision](../../.agents/notes/implemented/architecture/2026-12-11-native-time-context.md) describes how the reading follows the active transcript through retry and replay.

### Native Schedule

Open Schedule from the sidebar or conversation header to manage Host tasks. Standard and PTC root agents expose `schedule_create`, `schedule_list`, `schedule_view` and `schedule_edit`. The model supplies RRULE. The manager also accepts delays, absolute times, elapsed intervals, daily and weekly times, and five-field Cron. Each task can use an existing conversation, reserve one conversation to reuse, or create a fresh conversation for each delivery.

An active task retains its next UTC occurrence across Host restarts. After downtime a recurring task delivers the latest due occurrence and advances to the next future one. Run now preserves its next occurrence. A saved delivery records durable inbox acceptance. The Schedule settings control saved delivery retention and the minimum interval between deliveries that create fresh conversations. The [native Schedule decision](../../.agents/notes/implemented/architecture/2026-12-11-host-owned-native-schedule.md) describes recovery and storage limits.

### Native Web tools


`web_search` and `web_fetch` use Rust providers through the same direct and Code Mode dispatcher. Search requires explicit saved provider selection in `web-search`; chat credentials do not select a search provider. DeepSeek, Serper and custom HTTP search have settings sections and connection probes. Exa and Perplexity providers are optional native composition choices. Each operation snapshots its referenced credentials; DeepSeek auxiliary requests enter the durable session log before dispatch.

Fetch is anonymous and does not use Agent Browser cookies. It validates DNS addresses and redirects, ignores ambient proxies, and enforces response, decoding and output budgets. Private destinations require an explicit exact-origin exception in `web-fetch-http.allowedOrigins`. HTML conversion uses the embedded sealed formatter with configurable `web-formatter` budgets and no filesystem, network or process access. Results retain citation metadata and live/history presentation. The [native Web decision](../../.agents/notes/implemented/architecture/2026-12-10-native-web-providers.md) owns transport and formatter limits, including the native JSON Unicode limitation. These tools run without Node; resource generation and package checks use Node only at build time.

### Native shell and background jobs

The native Shell provider exposes `pwsh` on Windows and `bash` on other platforms through the shared Host and Code Mode. Standard shell calls open a fresh process in the session workspace with the saved `shell` deadlines and output budgets. Nonzero exits remain command results. Foreground cancellation and timeout stop the managed process tree before returning. Ambient credential variables are removed and managed `HYDRA_*` facts are rebuilt for the calling chat.

Background calls return a job id immediately. `job_list`, `job_output` and `job_kill` enforce chat ownership; output reads consume only new output. Jobs are process-local; committed notices survive restart. Background commands have no executor timeout. The `jobs` namespace controls admission and retention; `tool-jobs` controls bounded waits, completion delivery and wake limits. Completion notices enter the durable inbox and wake an idle chat by default; `completionDelivery: quiet` queues them for the next input. Reported terminal jobs may be evicted at the retention limit; active or unreported jobs remain protected. Foreground spill retention uses `shell.maxRetainedRuns`. Host shutdown awaits process, pipe and temporary-resource cleanup.

Windows restricted modes enforce the existing partial write policy, with explicit private-temp ownership and awaited grant cleanup. Ambient reads, network access, Everyone-writable paths and hard-link aliases retain the [Windows runner's limitations](../../packages/sandbox/sandbox-windows-acl/README.md). Unsupported restricted runners fail closed. Shell and Jobs have independent native inventory choices. The [native ownership decision](../../.agents/notes/implemented/architecture/2026-12-10-native-shell-and-jobs.md) records lifecycle and output separation.

Minimal selects a persistent terminal from the same Shell provider. Its `command` calls retain working directory, exported variables and shell functions across turns until the shell exits or is reset. Cancelled and timed-out commands reset the terminal and wait for process cleanup. Each live terminal remains bound to its session workspace and sandbox mode, and `exit` releases that mode for a permission change. Authored presets can select the applicable `@hydraharness/harness-tool-pwsh-persistent` or `@hydraharness/harness-tool-bash-persistent` consumer. On Windows, the agent keeps [PowerShell open without PSReadLine](../../.agents/notes/implemented/bug-fix/2026-12-14-native-agent-powershell-input.md) in ConPTY under the existing Job and sandbox token. Commands that require a PowerShell input prompt fail. POSIX uses a PTY in the managed process group under an unrestricted session.

Standard, PTC and Cordis select the same `present` tool. It records existing regular workspace files and optional descriptions for the closing turn. Relative paths resolve in the session workspace, and `tool-present.maxFiles` defaults to eight. File opening resolves the saved session event and file index, then checks the current workspace file before handing it to the local desktop. Opening uses the platform default application. Authored presets can select the native `hydra-native:deliverables` consumer or the DeepSeek `@deepseek-ai/dsh-tool-present` declaration.

#### HTML delivery and Windows Preview

For HTML, `present` checks declared scripts, stylesheets and images before recording the batch. Keep trusted local assets in the HTML directory or its subdirectories. Windows Preview runs inline JavaScript and local scripts. It blocks arbitrary network requests, remote stylesheets and remote images.

External scripts require Agent review for each HTML file, including scripts on familiar CDNs. In `scriptReviews`, supply every direct public HTTPS script URL, including module dependencies, with `decision` set to `inspect`. This requires Browser access and HTTP `web_fetch`. Inspection downloads without execution or delivery. In a later step of the same turn, use `allow` with each returned `sha256` and a specific `reason` only after checking the publisher, version, purpose and risks. Use `deny` or `uncertain` to refuse the batch. Pattern counts cannot establish safety. Preview reuses the approved bytes for that path and HTML content. Use trusted local dependencies for portable offline files.

When Browser is available, `present` checks startup in an isolated WebView2 child under the session's Browser permissions. It reports loading errors, script failures and blank visible 2D or WebGL canvases for repair. The check cannot verify visual quality, later interactions, WebGPU or worker drawing. Without Browser, the Host checks local declarations only. Code Mode returns `preview.rendered` for HTML deliveries. See the [Preview decision](../../.agents/notes/implemented/bug-fix/2026-12-13-native-html-preview.md).

The `tool-present` settings `maxPreviewScripts` and `maxPreviewScriptBytes` default to eight scripts and 4 MiB each, with a 32 MiB total. The default `previewTimeoutMs` is 15000 for each inspection batch or page startup. The positive `previewSettleMs` defaults to 900 and must be below that timeout.

### Agent presets

The writable preview offers **Standard mode** for direct tool calls, **Chat** for conversation with optional Web tools, **PTC mode** for Code Mode, **Minimal mode** for a persistent shell and `read_image`, and **Creator mode** for the Cordis preset. Choose a preset on the new-chat screen or pass `agentPreset` to `session.create`. A blank session's selection is saved immediately, including across a restart before the first prompt. After the Host admits the first prompt, the session keeps its preset ID. The preset viewer displays its `agent.cordis.yml` composition.

Set `agent-presets.default` to `standard`, `chat`, `code`, `minimal`, `cordis` or an available authored preset for new sessions. A trusted workspace can override it in `.hydra/settings.yaml` and `.hydra/settings.local.yaml`, with the local file taking precedence. Authored presets live under `$HYDRA_HOME/.agent-presets` or a trusted workspace's `.hydra/agent-presets` and contain `agent.cordis.yml` with an optional `preset.yml`. Personal presets with ID `chat` or `minimal` take precedence over the matching built-in. **View → Edit → Save as copy** validates the composition against the current Host before creating a custom preset. Copies preserve bounded regular-file assets and require an unused identifier. Document opening and removal require local operator authority, and inherited presets remain read-only. A live Agent pins its authored composition bytes even after source edits or removal. Each model step compiles those bytes against current Host settings and skips consumers owned by disabled Host plugins. Re-enabling a plugin restores its selections from the preset. Explicit Agent overrides take precedence. A cold restart resolves the current files again. Unsupported compositions remain visible and manageable but cannot run.

Chat uses a complete Hydra persona and offers `web_search` and `web_fetch` according to the configured Web providers. It also supports the optional [decision tools](#decision-model). Its search deadline is 60 seconds, subject to the provider's own limit. Chat has a session-scoped compaction policy and uses the shared `/compact` command. The `latest-reminder` effect adds a dated runtime message behind the newest admitted human message in each step. Its `language` and `timeZone` settings default to the Host locale and time zone. A reported browser time zone takes precedence. An authored preset can select the native owner or the DeepSeek package alias. [Chat preset decision](../../.agents/notes/implemented/architecture/2026-12-11-native-chat-preset.md)

Builtin preset documents explicitly select their tools. An authored `agent.cordis.yml` is a direct list of plugin entries. A native tool consumer selects exact names through `config.tools`; an empty list grants none. `config.namespaces` accepts owned Todo, Shell, Web-tool, Goal-tool, version-read or delegation-tool settings. Provider-only overrides, including Jobs, Obsidian endpoints and media configuration, are refused. A presentation-only native preset has no tools.

A scoped `@hydraharness/harness-persona` row selects a system prompt prefix and optional suffix. Templates resolve `{{provider}}`, `{{model}}` and `{{cwd}}` from the calling Agent. Complete mode uses the prefix as the entire system prompt. The generated prompt is saved in the same request header sent to the model.

```yaml
- name: '@hydraharness/harness-agent-tool-presentation'
  config: {mode: native}
- name: 'hydra-native:todo'
  config:
    tools: [todo_write]
    namespaces:
      tool-todo: {allowParallelInProgress: true}
```

MCP and WASM tool consumers require their explicit native row with `tools: []` and `deferred: true`. Search, load and dispatch stay within that Agent's selected providers. Host policy hooks remain active. Skill search/loading belongs to `hydra-native:tool-skills`; `hydra-native:local-skills` controls local discovery independently of imported skills.

### Default native tool consumers

Three native consumer groups provide nine default tools. Their [implementation decision](../../.agents/notes/implemented/architecture/2026-12-10-native-default-tool-consumers.md) records passing unit, executable integration and transcript checks. Distribution, startup benchmarking and profile cutover require separate acceptance.

`hydra-native:session-version-tools` selects `session_version_list` and `session_version_read` for the calling session. Reads do not select another version or inject unread histories. An Agent may override `tool-session-version.maxReferenceBytes` and `catalogPageSize`; defaults are 65536 bytes and 50 entries. Read offsets use UTF-16 positions returned by the bounded reference formatter.

`hydra-native:obsidian-knowledge` offers the three `obsidian_knowledge_*` tools and vault guidance when the plugin is enabled, the Agent selects the tools, and `OBSIDIAN_API_KEY` is configured. Host-owned `obsidian-knowledge.mcpUrl` selects the loopback MCP endpoint. The consumer verifies vault identity and exposes no generic MCP tools or filesystem fallback. Approved saves require the Host's decision for the exact prepared content.

`hydra-native:tool-media` selects `image_generate`, `image_generate_google`, `video_generate` and `gemini_web_retrieve`. Media configuration, provider endpoints, credential references and saved generation preferences remain Host-owned. Agent presets select tools without replacing those inputs. Generation results publish immutable attachment references; nested Code Mode calls refuse before generation. Google generation metadata does not enable an unsupported Google conversation adapter.

Live chat and reopened history use the same media cards. The Host derives those cards from saved tool events, including saved chats with failed generation calls.

### Bundled script runtime

Set `HYDRA_PRIMARY_RUNTIME` to the absolute path of a trusted runtime carrier containing `runtime.json` and `dependencies/`. The Host validates the manifest and declared files for its platform and architecture on the first `load_workspace_dependencies` call. It returns absolute Python and library paths with recorded Python distribution versions, plus Node.js and pnpm paths when present. The tool leaves `PATH` and package-manager settings untouched. The Desktop archive requires a separately supplied carrier.

Set `HYDRA_PRIMARY_RUNTIME_INSTALL` to an absolute, dedicated installation directory to stage and publish a local copy on first use. The Host can reuse a matching installed payload and retries failed preparation on a later call. A successfully prepared payload is shared for the Host's lifetime. Changing the carrier or installation directory requires a Host restart.

An available `hydra-native:workspace-dependencies` provider supplies one registration to Standard, PTC, Minimal and Cordis. Code (PTC) calls it through `run_code`. An authored preset can select `load_workspace_dependencies` or use an empty `@deepseek-ai/dsh-tool-workspace-dependencies` entry. The Host takes deployment paths from the launcher environment. [Runtime ownership decision](../../.agents/notes/implemented/architecture/2026-12-11-native-workspace-dependencies.md)

### Office documents

The bundled `office` skill activates `document_render`, `document_convert`, and `document_recalculate` in Standard and Code (PTC). A successful skill load or `/office` invocation enables the tools for the live Agent. A direct Agent restores its last saved tool declarations after restarting. A restarted PTC Agent loads the skill again. Authored presets can select the same native provider with the `@deepseek-ai/dsh-tool-document` alias and its `tool-document` configuration fields.

Set `HYDRA_OFFICE_ENGINE_ROOT` to the absolute root of the platform's native LibreOffice Kit 0.2.4 package. For PDF page rendering, the Host can use `pdfinfo` and `pdftoppm` from its `PATH`. Set both `HYDRA_OFFICE_PDFINFO` and `HYDRA_OFFICE_PDFTOPPM` to choose specific executables. The native engine and Poppler are supplied by the deployment.

The engine reads bounded snapshots of authorized workspace files and retained outputs owned by the same root conversation. Renders require an image-capable model and store immutable image attachments. Conversion and recalculation return temporary files under the Host profile for the Agent to copy through its existing shell policy. Retention, storage limits, conversation deletion and Host shutdown govern their lifetime. `office-kit` owns worker, archive and output limits. [Office runtime decision](../../.agents/notes/implemented/architecture/2026-12-11-native-office-kit.md)

### Delegated agents and inspection

Native spawn and fork tools use the Host's shared subagent runtime. Standard presents the tools directly and PTC presents them through `run_code`. An authored preset selects the same registrations. The composition compiler rejects duplicate tool names and duplicate delegation consumers for a provider kind. `interrupt_agent` is available when the authored control enables it. The parent-owned Web list, history, prompt and interrupt requests retain their session ID interface.

The model can name a subagent with one lowercase segment of up to 32 characters. Omission assigns the next available `agent-N`. `list_agents` shows the live root `lead` and reachable children, including nested paths such as `reviewer/checker`. `send_message` steers an active recipient at its next step or starts an idle recipient's next turn. A cold recipient can resume from its existing transcript while its creator stays offline. `wait_agent` observes newly pending next-step input without consuming it. Workflow members use their private catalog.

`list_agents` identifies unreadable branches as `corrupt`, `unavailable` or `unsupported`. A future descriptor version leaves readable descendants discoverable under their Session IDs. The Host rejects delivery and history access for the unsupported child.

Children inherit scoped permissions, presets and delegation depth. The Host composition defaults to eight occupied slots per tree. Set `subagent.maxActivePerTree` and `subagent.maxChildrenPerTree` to configure active capacity and a cumulative creation limit. An admitted failed setup spends a creation attempt when that limit is configured. Cold resume spends active capacity. Provider aliases are configured in `subagent-spawn-in-process` and `subagent-fork-in-process`. Foreground cancellation drains its child. Accepted background jobs run independently of parent cancellation. Settlement notices retain stable identities through durable admission to the creator. See the [native subagent routing decision](../../.agents/notes/implemented/architecture/2026-12-11-native-subagent-routing.md).

Standard and Cordis can call `cordis_inspect` through the shared `hydra-native:cordis-inspect` provider. Authored presets can select the same tool. Host queries expose the running version, the calling Agent's direct tool schemas and native configuration declarations without saved values. Client queries use the connected page's published provider manifest. The first schema-valid reply from the matching session settles the query. The Cordis preset selects supporting native tools and its own persona. DeepSeek's Host service and event catalogs and dynamic plugin operations require additional ports. Development HMR is excluded from packaged boot because it has no rebuild channel.

The workspace Files provider also supplies `read_image`. It accepts PNG, JPEG, WebP and GIF, checks the selected model's image support and reads from the bound workspace. Large images are resized within the attachment limits. The transcript stores an immutable attachment reference that the Host resolves for subsequent direct and Code Mode model requests. In a local session that offers `read_image`, pi-ai and DeepSeek Messages previews include the read-only normalized source path. Image offload references use the same mapping. A mapped read checks the session's attachment references before opening the source. [Normalized image paths](../../.agents/notes/implemented/architecture/2026-12-11-native-normalized-image-paths.md)

### Agent Teams

The `hydra-native:agent-team` provider owns one durable task board per root Session. Standard offers `team_task_create`, `team_task_list`, `team_task_get` and `team_task_update` when that root enables Team mode. PTC uses the same tools through `run_code`. An authored preset can select the same registrations. Mode is off by default. Configure `agent-team.defaultEnabled` for new roots and `agent-team.maxTasks` to change the default limit of 256 non-deleted tasks.

Tasks use revision checks, dependency readiness and owner authorization. The Lead can assign a task to a named continuable member of the shared tree. Advisory write scopes report overlap with other in-progress work. Disabling Team mode retains tasks. Normal forks start with their own board and the current new-root default. Task changes and Team mode changes leave the inbox idle until a member sends a message. The [Team persistence decision](../../.agents/notes/implemented/architecture/2026-12-11-native-agent-team-v2.md) describes root authority, concurrency and replay.

Open Agent teamwork in the root conversation's model menu to change mode. The Shared tasks action in the conversation header opens the board when the root enables Team mode and has tasks. The board shows task status, owners, dependencies and write-scope warnings.

### JavaScript and TypeScript Code Mode

For sessions with no recorded Agent preset, `tools.mode: code` in the preview's `settings.yaml` presents `run_code` and the current tool argument schemas. `both` presents `run_code` alongside the same native tool schemas, and `native` is the default. The same setting applies to all native Host entry points.

`run_code` accepts an async function body in JavaScript or TypeScript and a short `description`. Call the offered tools with `await tools.name(args)`. Use `console.log`, `print`, or `return` for text output. Use `inspect(...values)` to show selected text and images. For example, `inspect(await tools.read_image({ file_path: "diagram.png" }))` sends the image from the current workspace to the model. A mapped tool image can also be selected from a nested object or array. The transcript records each nested call and finalized result, then replays the program's selected output to the model. If a tool other than `read_image` returns images without usable mappings, its original result enters the next model step as context. [Code Mode image inspection](../../.agents/notes/implemented/architecture/2026-12-11-native-code-image-inspection.md)

Tool calls return JSON values when the tool supplies JSON and strings for text results. The Host dispatches calls in order and enforces the session's current permissions and approvals. Capability selections change the available tools on the next model step.

The Host starts a fresh QuickJS worker for each program. Oxc transforms TypeScript inside the worker. The worker has no module loader, environment variables, network API or filesystem API. Each program allows 24 tool calls, 24 MiB of QuickJS heap, 64 KiB of output and 30 seconds of wall time. Each Host runs up to two workers concurrently. If the program reaches its deadline, the model receives `Code Mode execution timed out` without partial program output.

### Native bundle installation

Use a local directory containing `plugin.toml` and all required artifacts. `inspect` validates the manifest, supported permissions, complete file tree and artifact digests. WASM inspection compiles the component and checks its declared entry-point signatures without running it. MCP inspection does not start the executable. Inspection accepts a source directory independently of its folder name and does not require `HYDRA_HOME`.

```sh
hydra-harness plugins inspect /path/to/bundle
hydra-harness plugins install /path/to/bundle --bundle-sha256 <reviewed-source-SHA-256>
hydra-harness plugins list
hydra-harness plugins install /path/to/new-bundle --bundle-sha256 <reviewed-new-SHA-256> --replace-sha256 <installed-SHA-256>
hydra-harness plugins disable example --bundle-sha256 <installed-SHA-256>
hydra-harness plugins enable example --bundle-sha256 <installed-SHA-256>
hydra-harness plugins remove example --bundle-sha256 <installed-SHA-256>
hydra-harness plugins prune
```

Profile operations require an absolute `HYDRA_HOME`. The version-one `native-plugin-bundles.json` document selects installed revisions and activation. Installation stages a private copy, verifies its fingerprint and atomically publishes the registry entry. An existing installation requires its current replacement fingerprint. Authored-directory ID collisions, links, unsupported permissions, missing interfaces and stale fingerprints are refused. Installed activation belongs to this registry; the manifest's `enabled` field controls authored-directory loading. Changes are read at discovery and dispatch, and invalid registry data fails closed.

The cache resides at `$HYDRA_HOME/plugins/data/bundles/<bundle-SHA-256>/<id>/`, with an ownership record beside each bundle directory. Empty lease files live separately at `plugins/data/bundle-leases/<bundle-SHA-256>.lease` and persist across reinstallations. The registry's validated `cacheLimitMb` setting defaults to 512 MiB and accepts 128–4096 MiB; installation accounts for payload and ownership-record bytes before accepting growth. Source and copied bundles allow at most 4096 entries, 64 directory levels, 32 MiB per file and 128 MiB in total. `prune` deletes unused validated revisions and owned interrupted staging. Registered or leased entries remain cached. Trusted MCP workers hold shared leases until exit, and pruning requires an exclusive lease.

Removal withdraws the installation and forgets its MCP tool grants while retaining private plugin data and transcripts. Physical revision cleanup is a separate `prune` operation. A changed bundle receives no previous tool grant. The permanent, empty `native-plugin-bundles.json.lock` file uses an OS lock released on process exit; its presence does not indicate a running operation. [The installation decision](../../.agents/notes/implemented/architecture/2026-12-09-native-plugin-bundle-lifecycle.md) records publication and cache ownership.

### Creator bundle candidates

In an eligible Web conversation, the `personalized-pages` skill can propose a Creator card for a conversation tab or a left sidebar entry. **Create** starts a child using the conversation's configured model, a new task directory, and only native file tools and `structured_output`. The child receives the agreed brief, placement, and optional initial content. The Host checks the generated package and saves the selected revision after the child completes with `ready: true`.

The card shows generation, installation, cancellation, and failure. **Undo** withdraws the selected revision. **Restore** reselects that revision. The receipt records profile selection and reports browser application as `unconfirmed`. After an interrupted Host job, the next card action reconciles the receipt with the profile registry. The conversation must allow workspace writes to start a job.

`inspect-creation` checks the reserved package name, insert-only `cordis.patch.yml`, built JavaScript entries, and contained portable links. It reports the resolved entries and SHA-256 of the captured tree, using portable separators for Windows link targets. Inspection needs only the built source directory and reserved package name.

```sh
hydra-harness plugins inspect-creation /path/to/built-package --reserved-package @dsh-local/example
hydra-harness plugins stage-creation /path/to/built-package --reserved-package @dsh-local/example --bundle-sha256 <reviewed-SHA-256>
```

`stage-creation` uses absolute `HYDRA_HOME` and retains a checked copy under `plugins/data/creation-candidates/<SHA-256>`. The copy must match the reviewed digest before publication. Reusing a digest checks the cached tree before returning its path. The cache admits up to 32 candidates and uses the `cacheLimitMb` byte limit independently of the native bundle cache. A candidate is inert data outside the installed plugin registry. [Creator admission design](../../.agents/notes/proposed/architecture/2026-12-12-native-creator-bundle-admission.md)

```sh
hydra-harness plugins install-creation --reserved-package @dsh-local/example --bundle-sha256 <reviewed-SHA-256>
hydra-harness plugins list
hydra-harness plugins undo-creation --reserved-package @dsh-local/example --bundle-sha256 <reviewed-SHA-256>
hydra-harness plugins restore-creation --reserved-package @dsh-local/example --bundle-sha256 <reviewed-SHA-256>
```

The profile registry reserves a maximum of 32 Creator package names in the `@dsh-local/` scope. Install and Restore verify the retained copy using the package name and reviewed SHA-256. Undo withdraws the selection while retaining its reservation and files for Restore. A repeated request for the same state returns `changed: false`. The CLI reports durable selection in `installed` and leaves `application` at `not-applied` because a CLI operation does not confirm activation in a browser.

The native Web Host publishes selected Creator clients to the existing boot and live plugin graphs. A package declares `dsh.client.platform: web` and its built `./client` export uses the browser build's `window.__ModuleLoader__.load` registration with the exact reserved package ID. The Client can use packaged dependencies and platform seed modules. The Host retains verified Client bytes in memory and serves the current package asset to same-origin owners at its reviewed SHA-256. Profile selection changes are polled every 500 ms. Undo withdraws the graph entry and its asset. Support for generated Host JavaScript and the right sidebar remains pending.

### WASM tools

Install a binary component and `plugin.toml` under `$HYDRA_HOME/plugins/<id>/` in a dedicated preview profile. The component implements the [Hydra tool WIT world](wit/hydra-tool.wit). The [echo fixture](tests/fixtures/wasm-echo.wat) can be compiled to a binary component with `wasm-tools parse`. Put its lowercase SHA-256 digest in the manifest. Building the Host with Wasmtime 48 requires Rust 1.95 or later.

The `plugins/cache`, `plugins/data` and `plugins/external` directories are excluded from WASM plugin discovery.

```toml
[plugin]
id = "example.echo"
version = "1.0.0"
api_version = "1"
runtime = "wasm"
enabled = true
artifact = "tool.wasm"
sha256 = "<binary component SHA-256>"

[capabilities]
tools = true

[permissions]
filesystem = "none"
network = []
credentials = []
process = false

[limits]
memory_mb = 8
timeout_ms = 5000
fuel = 20000000

[[tools]]
name = "echo"
description = "Return the input received by this component."
input_schema = { type = "object" }
```

`capability_search` and `capability_load` select manifest tools by their exported names, such as `wasm__example_echo__echo`. The tool receives its declared name and a UTF-8 JSON object. The Host checks the manifest again after one-time approval and verifies the component bytes before execution. Each call gets a fresh Wasmtime store with bounded memory, fuel, execution time, and I/O. Tool runtimes receive no host imports. Resource, model and UI plugin capabilities require separate runtime support.

### Confined external MCP plugins on Windows

Put an executable, its runtime dependencies and `plugin.toml` in `$HYDRA_HOME/plugins/external/<id>/`. The native MCP provider discovers enabled bundles on demand. These manifests require an OS sandbox; ordinary user-defined and imported stdio MCP records retain their trusted-process behavior. Other operating systems, filesystem grants outside managed bundle/data, network grants, credentials and subprocess grants are refused.

```toml
args = []

[plugin]
id = "example"
version = "1.0.0"
api_version = "1"
runtime = "mcp"
enabled = true
artifact = "server.exe"
sha256 = "<executable SHA-256>"

[capabilities]
tools = true

[permissions]
filesystem = "private"
network = []
credentials = []
process = false

[limits]
memory_mb = 128
timeout_ms = 30000
```

The ID uses up to 22 MCP name characters. The executable path is relative to the bundle. All bundle files participate in its revision; a changed or disabled definition invalidates loaded tools and pending approvals. Tools use names such as `mcp__external_example__lookup`. Their default `ask` policy uses the common one-time approval and transcript flow. Headless can start the confined server and discover its tools; calls that still require approval record an unavailable decision and refuse invocation. Managed manifests cannot grant their own preapproval. A malformed enabled bundle retires the external catalog rather than running with weaker permissions.

With an absolute `HYDRA_HOME`, the Rust CLI manages operator grants without Node or frontend assets:

```sh
hydra-harness plugins external list
hydra-harness plugins external policy example lookup allow --bundle-sha256 <reviewed-bundle-SHA-256>
hydra-harness plugins external policy example lookup deny --bundle-sha256 <reviewed-bundle-SHA-256>
hydra-harness plugins external policy example lookup ask --bundle-sha256 <reviewed-bundle-SHA-256>
hydra-harness plugins external revoke example
```

`list` reports enabled bundle revisions and their effective tool rules without starting plugin processes. `policy` names the exact raw MCP tool, such as `lookup`, and accepts only the currently admitted bundle SHA-256. `allow` permits that tool on all Host surfaces, including Headless; `deny` refuses it and `ask` restores one-time approval. The version-one `$HYDRA_HOME/external-tool-policy.json` document is outside the bundle and private plugin data. Its atomic edits use a profile-local file lock. A different bundle revision defaults to `ask`; an old fingerprint cannot authorize the replacement. Changed rules invalidate loaded tool instances before dispatch. `revoke` removes every rule for that plugin without requiring the bundle to remain installed. Unsupported or malformed policy documents retire the external catalog. The process keeps its declared OS confinement even when a tool is preapproved.

Windows capabilities default to none. A runtime that initializes through Windows registry services, including the verified CPython 3.13.5 bundle, can declare `windows_capabilities = ["registryRead"]` in `[permissions]`. The Host accepts only this named capability; unknown names, raw SIDs and duplicates are refused. Windows key ACLs still govern access, and the runner changes no registry ACLs. The one-time approval names Windows registry access. Removing the declaration retires the process and removes the capability from its replacement token.

The [Windows runner](src/host_sandbox_windows.rs) creates an LPAC AppContainer with no network capabilities. The bundle is readable and executable, while `$HYDRA_HOME/plugins/data/external/<id-sha256>/` is writable. Validated private data receives protected owner/SYSTEM/administrator DACLs before the package SID and Low mandatory label are applied. `HYDRA_PLUGIN_ROOT` and `HYDRA_PLUGIN_DATA` identify these directories; the working directory and user-profile environment point at private data. Windows redirects `LOCALAPPDATA`, `TEMP` and `TMP` into package directories below that data root. The runner creates and confines these directories before starting the child; files stored there survive process and Host restarts. The child receives no ambient credentials, executable search path or Host configuration. It inherits only stdin, stdout and stderr. Managed trees refuse links and reparse points before ACL grants; no workspace or external runtime-installation ACLs are changed.

A kill-on-close Job permits one process and 16–1024 MiB of committed memory. Calls time out after the manifest's 100–120000 ms deadline. Cancellation, timeout, manifest retirement and Host shutdown use the same supervised MCP lifecycle. A trusted runner process holds the AppContainer and starts the restricted executable suspended until its Job has been assigned. The [decision](../../.agents/notes/implemented/architecture/2026-12-09-managed-external-plugin-confinement.md) distinguishes this policy from the shell's write-only sandbox and records the declared Windows capabilities.

### WASM policy hooks

Install a component that implements [Hydra's hook WIT world](wit/hydra-hook.wit) in the same profile plugin directory and declare its `artifact` and SHA-256 digest in `plugin.toml`. The following fields register one policy before the `write` and `edit` tools dispatch.

```toml
[capabilities]
hooks = true

[[hooks]]
name = "project-policy"
point = "before-tool"
tools = ["write", "edit"]
```

The hook receives its declared name, the exact tool name, and its JSON arguments. An empty optional result proceeds through the Host's existing permissions and approvals. A reason denies the call, and a matched component that fails execution also blocks dispatch. The check covers direct invocations, `run_code`, and its nested tool calls. Enablement and digests come from the locally installed plugin manifest. Workspace files cannot grant this capability. The session records the plugin identity and outcome before dispatch, while the tool result carries any denial. [Command hooks](#command-hooks) have separate configuration and trust.

The access selector and `/permission` use the existing [permission presets](../../packages/interaction/permission-presets/README.md). The Host records the selected preset, sandbox name, and approval policy in the session log. `permission.defaultPreset` sets the initial choice for new sessions. With `ask`, an MCP invocation opens the one-time approval panel. A switch to `never` closes a pending approval and rejects future calls that require one. The Host adds its effective MCP approval instructions to the persisted request header and to the model request.

Global **Default permissions** and **Full access** in Settings save the new default and apply it to currently served, unarchived chats. Each successful chat update commits its permission, sandbox and approval changes before the live projection updates. The response reports each chat's outcome so the Settings row can retry failures. A retry also applies the selection when the saved default already matches. Archived and unopened conversations retain their recorded permissions. A workspace selection changes the default for new chats in that workspace.

The workspace trust RPCs record decisions in `workspace-config.trustedRoots` in Host settings. A trusted registered workspace reads overrides from `.hydra/settings.yaml` and then `.hydra/settings.local.yaml`. A defined MCP server list replaces the inherited list, and an empty list disables inherited servers in that scope. MCP connections are scoped to their workspace, and a blank stdio working directory uses that workspace's root. Revocation retires the workspace's connections and subsequent discovery uses global settings. Saved sessions retain their recorded permission and Agent preset choices.

The local workspace Settings API reads and edits `permission.defaultPreset` and the built-in Agent preset default `agent-presets.default`. Each response includes the selected layer's override, inherited value, and revision. Reset removes the override so the next session inherits the enclosing default. The Host refuses a save when the selected section changed after the form read it. The [workspace settings fixture](tests/snapshots/native-workspace-settings.json) checks trust, pinned defaults, and restart.

**Open configuration file** opens the selected global, shared or personal settings document through the operating system. The Host resolves the registered workspace ID and layer itself, requires a same-origin loopback request, and rejects linked files and directories. It creates an empty document when missing and preserves an existing document even when its YAML is invalid. Windows uses the file association and falls back to Notepad when none exists. macOS uses its text editor, Linux requires a graphical session, and WSL translates the path for the Windows opener. Opening a document does not require Node.

The `read`, `write`, and `edit` tools operate on UTF-8 text files in a chat's registered workspace. They share the native editor's directory-handle traversal and reject parent traversal, links, and reparse points. Reads return bounded line windows. Replacing an existing file requires its current version to have been observed by that session. A write or edit rechecks the session's current access mode at dispatch, even if the model already received its schema. Read only allows reads. Edit and Auto-Pilot allow mutations within the registered root. Automatic formatting requires a native backend.

Session Review records native Write and Edit in the [shared file review format](../../packages/fs/fs-review/README.md). The Host saves the before bytes before publishing the mutation and commits a bounded diff with its post-edit SHA-256. Keep retains the Undo action. Undo checks the current hash and the original snapshot and restores the raw bytes or removes the agent-created file. An interrupted record stays visible as unavailable. The existing Review panel reads session history through `review.list`, `review.keep`, and `review.undo`.

`review.workspace` provides uncommitted, unstaged, staged, commit, and branch comparisons using Git on the session host. The comparison starts in the saved session directory, including a subdirectory of a linked worktree. For uncommitted and unstaged views the Host compares Git objects with bytes read from the worktree. Repository clean filters and custom encodings are outside that comparison. The response reports when the file or byte budget limits the result.

Stdio runs the configured executable with the Host's user access. A relative executable path containing directory components resolves from the configured working directory. The child receives the scrubbed ambient environment and the entry's explicit `env`. Streamable HTTP sends the configured headers only to the specified endpoint. The Host records the approval and the tool result in session history. Recovery records an unknown outcome for an interrupted external call. A subsequent call checks the current approval policy. Managed native bundles use their declared OS confinement and Host-owned tool grants.

Rust-owned transcripts use the existing checksummed Zstandard format. History reads from the verified prefix when the last frame ends mid-write. The next admitted prompt discards the incomplete batch and closes the interrupted logical turn before starting the new one. A structurally complete frame with a bad checksum stops recovery and leaves the file intact. Production profile import, complete layered plugin composition and the remaining Browser/platform adapters require additional migration work.

Run `cargo test --locked --manifest-path apps/desktop/Cargo.toml --features rust-host --lib --test host-http` to check the executable's loopback routes, frontend responses, transcript reads, and shutdown. Its keyless scenarios run the Host against a local model and compare the [inbox and turn events](tests/snapshots/native-chat-queue.txt), [saved image message](tests/snapshots/native-image-prompt.json), [model changes](tests/snapshots/native-model-switch.json), [MCP tool turn](tests/snapshots/native-mcp-turn.json), [workspace MCP results](tests/snapshots/native-workspace-mcp.json), [permission switch](tests/snapshots/native-permission-presets.json), [workspace file operations](tests/snapshots/native-workspace-files.json), and [session review](tests/snapshots/native-review.json) with expected transcripts. `hydra-desktop --smoke-rust-host <host-executable> <frontend-dist-directory>` runs the Rust Host through the Desktop process supervisor and verifies HTTP readiness and parent-pipe shutdown.

The desktop launcher uses Rust and Tauri 2. It starts the existing Hydra Host with Node.js, binds it to a local loopback port, and loads the Web UI in the OS WebView. Chat, workspace configuration, and session persistence continue to use the same Host and Hydra home.

## Build and run

Install stable Rust and the system tools for the operating system where the app will run. Linux needs WebKitGTK 4.1, version 2.40 or later. Windows needs the MSVC C++ build tools and WebView2. macOS needs the Xcode command-line tools and uses the system WKWebView. [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/)

Run from the repository root:

```sh
pnpm install --frozen-lockfile
pnpm run build
pnpm run desktop:build
pnpm run desktop
```

The [Desktop workflow](../../.github/workflows/desktop.yml) builds x64 and ARM64 packages on Linux, Windows and macOS. It checks the standalone executable with the CLI, then tests the assembled native package and publishes `hydra-native-<target>.tar.gz`. Windows builds use MSVC and the system WebView2 runtime. Linux builds use Ubuntu 22.04 with the updated WebKitGTK packages and require compatible GTK and WebKitGTK system libraries.

The [npm installation](../../docs/user/guide/desktop.md#install-with-npm) provides the native pair and frontend. The [CLI reference](../cli/reference/README.md#desktop) describes discovery and the `HYDRA_DESKTOP_BIN` override. A standalone executable outside the checkout needs `HYDRA_DESKTOP_CLI_ENTRY` pointing to the CLI package’s built `lib/bin.js` when launched directly.

On Windows, `hydra desktop --install-shortcut` creates **Hydra Harness** shortcuts on the Desktop and Start Menu. Packaged installations launch the adjacent Host directly. Standalone previews record the Node and CLI paths. Rerun the command after moving the installation. The Start Menu shortcut also registers the [Windows notification identity](https://learn.microsoft.com/windows/win32/shell/enable-desktop-toast-with-appusermodelid).

On Windows, `hydra desktop --wsl "Ubuntu-24.04"` starts the Host in the named WSL distro and opens the Windows Rust window. Install the matching Hydra CLI and supported Node.js on the distro's login-shell PATH. The Host uses the Linux user's `~/.hydra/desktop-host` and needs WSL localhost forwarding. Open folders through Hydra's workspace browser using Linux paths. Files uses the selected distro's Windows share and keeps Linux paths in the editor and clipboard. Linux names that cannot be represented in the Windows share are omitted. Terminal runs the distro user's shell from the selected workspace or Linux home. [Windows and WSL integration](https://learn.microsoft.com/en-us/windows/dev-environment/wsl-interop)

On Windows, **Settings → General → Agent environment** shows the running environment and the saved choice. **Check runtimes** checks the installed WSL distributions for compatible Node.js and Hydra. The CLI and Start Menu shortcuts apply the saved choice after a clean shutdown. After an interrupted run, the launcher opens the last active environment. Use `--native` or `--wsl <distro>` to override the choice for one launch.

Rust keeps the launcher state at `desktop/environment.json` under the Windows Hydra home, including when the Host runs in WSL. Only one desktop launcher writes this profile's environment at a time. On first use it imports the active and requested choices from the legacy Electron profile when available. The Rust launcher resolves the installed runtime again and leaves the legacy file available for rollback.

## Verify

The Rust crate contains its application icons and the reference snapshots for Files, Terminal and window zoom. The reference snapshots were copied from the pinned Electron implementation. Rollback tests can still use a separate Electron baseline checkout.

```sh
cargo test --locked --manifest-path apps/desktop/Cargo.toml --features desktop
HYDRA_TELEMETRY_DISABLED=1 pnpm run desktop:smoke
HYDRA_TELEMETRY_DISABLED=1 pnpm hydra desktop --smoke-window
```

The smoke checks the real Host serves its renderer and shuts down when the supervisor closes the ownership pipe. The window smoke checks the native Edit menu against the Electron action list, waits for the WebView to finish loading the expected page and closes the window. On macOS it invokes the AppKit quit request and the desktop workflow checks that it reaches Hydra's window close handling. The session-window smoke opens a pop-out and checks that its Rust system browser command rejects a local file. In a graphical session, `pnpm hydra desktop --smoke-terminal-window` verifies that changing the shell keeps the running PTY, then checks the selected shell, output and exit code after restarting the same terminal ID. Use a temporary `HYDRA_HOME` for an isolated run.

Run `python -B apps/desktop/tests/present-sdk-smoke.py --host <hydra-harness> --temp-root <existing-test-directory>` with a built native Host and the source SDK dependencies installed. The fixture compares TypeScript and Python against the same expected conversation, then restarts the Host and checks saved events. Use `--scenario query` to verify command receipts, completion and inline Plan images through both clients' public `run()` APIs. Use `--scenario plan-review` to verify interactive approval and feedback. Use `--scenario decision` to check an advisory request, the calling tool result and restart replay. Other scenarios cover inline image replay, image offload, and ordered DeepSeek Messages replay.

On Windows with a WSL distro that has the matching Hydra CLI and supported Node.js on its login-shell PATH, run `hydra desktop --smoke-wsl <distro>`. The test boots Hydra with a disposable Linux profile and verifies that Windows IPv4 loopback reaches the same Host instance. It checks the renderer, reads a fixture with the Rust Files backend through the distro's Windows file share and registers the workspace using its Linux path. It closes the supervisor pipe and checks that the temporary workspace is gone. WSL localhost forwarding must be available. [WSL networking](https://learn.microsoft.com/windows/wsl/networking)

On Linux, `node apps/desktop/tests/wsl-host-bootstrap.mjs` runs the WSL launch command against the built CLI. It verifies that the loopback response belongs to the launched Host, checks the disposable profile and reopens a workspace from the persistent WSL profile. The fixture presents Linux display variables and an executable chooser on PATH to verify that workspace browsing still uses Linux paths through the Host. It uses a private Linux home throughout.

On Linux, `node apps/desktop/tests/terminal-workspaces.mjs` starts the built app twice with a disposable workspace and profile. It exercises the directory picker, workspace switching, the projectless task root and persistence across restart. It drives both terminal panels and compares their workspace and tab transcript with the Electron snapshot. Run `/usr/bin/python3 -B apps/desktop/tests/hotkeys.py --workspace` to confirm the typed folder and switch to a registered workspace through XTest on a private Xvfb display.

Pass `--workspace-only` to `node apps/desktop/tests/terminal-workspaces.mjs` on any desktop target. The fixture opens a typed path, switches to a saved workspace, cancels after an invalid path, creates a directory and reopens the same workspace and session after restart. It saves global custom instructions, verifies their content and the global Models sections after switching workspaces and restarting, and checks that both workspaces' instructions stay intact. The desktop workflow runs this fixture on each OS.

Run `/usr/bin/python3 -B apps/desktop/tests/native_picker.py` with KDialog on PATH and Zenity absent. Pass `--zenity` to drive Zenity through XTest and AT-SPI or `--zenity-wayland` to run it under nested KWin. Pass `--wayland` to test KDialog on the selected Wayland compositor. The fixture needs PyGObject and AT-SPI. It cancels one dialog, then verifies that selection in a second dialog registers exactly one workspace with an active session. The Zenity runs exercise GTK’s own chooser.

On Windows and macOS, the Hydra window that requests a native folder chooser owns it, including session pop-outs. Windows requires the requesting window to be in the foreground. macOS requires it to have focus. A confirmed choice goes through the same workspace registration as the in-app chooser. Cancelling keeps the active workspace. [Rust File Dialog API](https://docs.rs/rfd/0.18.0/rfd/struct.AsyncFileDialog.html)

Run `/usr/bin/python3 -B apps/desktop/tests/browser-smoke.py` to exercise the embedded Browser on a private Xvfb display. The fixture drives the native page through XTest and checks browser controls, appearance, isolation, file transfers and saved history across restart. It uses mock camera and microphone devices to verify denial for the main document and a cross-origin frame. Its print check needs Poppler’s `pdftotext` and GTK’s Print to File backend. Set `HYDRA_TEST_ELECTRON_BASELINE` to a built Electron reference checkout to seed the legacy profile with a page visit, download, bookmark, page zoom setting and a signed-in local fixture account. The fixture reopens that account in Electron after Rust clears the WebKit profile. Pass `--wayland` to run the Rust app with KWin nested in Xvfb. Set `HYDRA_TEST_BROWSER_AUDIO=1` to measure actual playback through a private PipeWire instance using `pipewire-pulse`, `wireplumber`, `pactl` and `parec`.

Run `python -B apps/desktop/tests/browser-cef-native-smoke.py --packaged --desktop <desktop-executable> --worker <cef-worker-executable> --temporary-root <existing-directory> --extended` on Windows x64. Repeat with `--core`, `--advanced`, `--connected`, `--lab` and `--debug` separately for forms and tab lifecycle, gestures and diagnostics, transfers and PageAgent, delegated evidence and per-call debugging approvals. For a source preview replace `--packaged` with `--host <host-executable> --frontend <staged-frontend-directory>`. This runs a local scripted model on a private Windows desktop with an empty application PATH. The receipt records tool round trips, PNG paths, process names and peak committed memory for the application Job.

The [native Browser pane smoke](tests/browser-platform-smoke.mjs) checks tab navigation, placement, shell dialogs, pop-out ownership, and isolation from Hydra bridges. On Windows it also verifies that WebView2 denies website requests to the Host and preserves a persistent cookie after restart. The [Browser agent smoke](tests/browser-native-agent-smoke.mjs) sends Hydra agent turns through a loopback model. It checks form interaction, viewport capture, rejection of old element indexes, and blocked operations during takeover. On Windows it waits for the owning conversation, verifies cookie persistence across restarts and checks isolation in another conversation. The Rust Host also verifies one-time approval and restored login ownership. Run `node apps/desktop/tests/browser-native-agent-smoke.mjs headless` with the built CLI and Playwright Chromium to repeat the Node CI check without opening Desktop. Pass `web` to test the Web profile.

The [Browser smoke](tests/browser-platform-smoke.mjs) on Windows and macOS requires one active blank tab before the first navigation. It checks history, viewport placement, isolation from the Host and separate tabs in a session pop-out. On macOS, the test uses private WKWebView stores for the two windows.

The [Files smoke](tests/files-workspace.mjs) compares the workspace editor with the Electron operations snapshot. After each Save, the check waits for the editor to clear its unsaved marker before comparing the file on disk with the expected text. On Windows and macOS run `node apps/desktop/tests/files-workspace.mjs` to check the editor against a disposable workspace. Run `node apps/desktop/tests/files-workspace.mjs x11` to move a folder with an unsaved editor draft using XTest on a private Xvfb display. The check scrolls the destination into view and verifies that the pointer can reach both folder rows before dragging. Replace `x11` with `wayland` to run KWin nested in Xvfb. Add `--system` to verify the selected file in Kate and Dolphin through AT-SPI. The system check needs KDE tools, PyGObject and AT-SPI.

The [Appearance smoke](tests/appearance.mjs) runs on Linux, Windows and macOS. It changes Appearance through General Settings, checks the native window and WebView in the main window and a session pop-out, then reopens the app with the saved preference. Run it with a graphical session and the built CLI.

The [General Settings smoke](tests/general-settings.mjs) checks Appearance in the WebView and GTK, shell selection, Full view, native close confirmation, independent terminals, workspace-scoped Files in a pop-out, global instructions and persistence across a second desktop launch. It uses a disposable profile and also runs under Xvfb.

Run `/usr/bin/python3 -B apps/desktop/tests/quit.py` to drive File → Quit Hydra, Ctrl+W and Ctrl+Q on a private KWin X11 display. Pass `--wayland` for KWin nested in Xvfb. The fixture verifies the windows and terminals kept by Cancel, then checks that the Host listener and both terminal processes exit.

On Linux, run `xvfb-run -a /usr/bin/python3 apps/desktop/tests/notifications.py` to exercise a complete Host turn, the renderer and native notification activation. The fixture starts its own D-Bus session and notification service. It needs `dbus-run-session` and PyGObject.

Run `pnpm hydra desktop --smoke-hotkeys` on X11, Windows or macOS to check OS registration, rejection of an invalid key and release. The Linux [shortcut smoke](tests/hotkeys.py) presses a registered shortcut through XTest, tests a conflicting X11 grab, and relaunches with the saved binding. Run `/usr/bin/python3 apps/desktop/tests/hotkeys.py` to start a private D-Bus session and Xvfb display. Pass `--zoom` to replay the Electron zoom transcript with X11 key events and check the Review layout at four window sizes and six zoom levels. On Windows and macOS, `hydra desktop --smoke-zoom` uses the native zoom actions and checks the resulting WebView scale against the same transcript. Pass `--window` or `--window-wayland` to also exercise window shortcuts under KWin. Pass `--menus` or `--menus-wayland` to verify the native Edit and View selections. The X11 input fixture needs `xwininfo`. Separately, `--wayland` uses the selected Wayland display and starts a private shortcut portal, which needs PyGObject.

The Linux [profile rollback smoke](tests/profile-rollback.py) starts both desktop versions, a loopback model and a local website account. Run `/usr/bin/python3 apps/desktop/tests/profile-rollback.py --baseline /path/to/built-electron-checkout --installed-cli /path/to/node_modules/@hydraharness/harness/lib/bin.js --rust /path/to/hydra-desktop`. The test takes a built checkout at the pinned Electron commit and a separately installed candidate CLI. It creates and copies its own profile, uses XTest to close the real windows, and checks that each Host stops. After rollback it opens the website account in Electron and verifies that the saved cookie and localStorage are still usable. Add `--in-place` to reuse the same isolated profile across all three launches. If the Host reports `EMFILE` from its file watcher, set `CHOKIDAR_USEPOLLING=1` for the test process. The fixture needs Xvfb, D-Bus, `xwininfo`, `ss`, and the XTest library. [Browser permissions and profile rollback fixtures](../../.agents/notes/implemented/testing/2026-12-02-browser-permissions-and-rollback.md)

On KDE Wayland, Hydra keeps File and View in its window when `GTK_MODULES` includes `appmenu-gtk-module`. The WhiteSur version of that module can crash GTK during workspace selection when menu export is enabled. Run the window smoke from the logged-in graphical session and check its exit status. If the active AT-SPI user service advertises an obsolete socket, restart that service.

## Migration status

On Windows, open **View → Browser** to browse HTTP and HTTPS pages in WebView2. Each Hydra window owns its tabs. The address bar supports back, forward, and reload. Persistent cookies are stored in `desktop/browser` under the Hydra home. Website pop-ups, downloads, and device permission requests are blocked.

Window menu actions apply to the focused window. Each session window keeps its own zoom level. Ctrl+= or Ctrl+Shift+= zooms in, Ctrl+- zooms out, and Ctrl+0 restores actual size. macOS also supports the Command equivalents. New Chat, Toggle Sidebar, and Toggle Bottom Panel use the focused shell's existing actions. Toggle Full Screen changes the window's native fullscreen state. The Edit menu offers Undo, Redo, Cut, Copy, Paste, Delete and Select All for the focused input on Linux, Windows and macOS. On Linux it also edits the embedded Browser page when the page has focus. The View menu opens the integrated Terminal and Files on each desktop platform. It also opens Browser on Windows and Linux. The main window and session pop-outs offer independent bottom and right terminals with workspace-scoped native PTYs. General Settings controls the shell for new terminals, close confirmation and Full view. Windows lists installed PowerShell 7, Windows PowerShell and Command Prompt. Linux and macOS list the session shell and the installed Bash, Zsh and sh. Automatic uses the first installed Windows choice or the Unix session shell. Terminal, Files, session-window and native settings commands use the exact per-run Host origin.

Quit Hydra requests close in all open windows. On macOS, Quit from the Dock routes through the same action. Close confirmation in General Settings applies independently to each window on Linux, Windows and macOS. Shortcut only applies to Ctrl+W and Ctrl+Q on Linux and Windows or Cmd+W and Cmd+Q on macOS. On Windows it also applies to Alt+F4 when the Hydra WebView has focus. Always also applies to menu, Dock and title bar close requests. Cancel keeps the corresponding window and its terminals alive. The last closed window ends the desktop and the shared Host.

Appearance applies to the WebView and both terminal panels. On Linux, Light and Dark apply the corresponding Adwaita palette to Hydra's GTK widgets. System restores the session theme. Websites in Browser keep the system color scheme when Hydra changes appearance. The compositor owns any window decorations it draws.

Files reads and edits text inside the registered workspace. Save preserves the file's BOM and line endings. It keeps Unix permission bits and the Windows discretionary access list. Rename and move reject a destination that already exists. Open in System App uses the default association. Reveal selects the item in Finder on macOS or Explorer on Windows. [Finder selection](https://developer.apple.com/documentation/appkit/nsworkspace/activatefileviewerselecting(_:))

**Appearance** in General Settings applies to all Hydra windows, including session pop-outs. Light and Dark set the native appearance and the WebView palette. System releases the native override and follows the operating system.

**Launch at login** in General Settings opens the system startup page on Windows and macOS. Windows reports the current executable's registration under the Hydra application ID. macOS 13 and later reads the main app's registration from Service Management. The operating system owns changes to login items. [Windows Settings URI](https://learn.microsoft.com/windows/apps/develop/launch/launch-settings-app#apps) and [macOS Service Management](https://developer.apple.com/documentation/servicemanagement/smappservice)

Linux notification delivery uses the running desktop notification daemon and the shared Host preferences. Closing Hydra withdraws the outstanding notices it owns. The daemon controls banner display and sound, and the default notification action opens the originating chat. [Desktop Notifications Specification](https://specifications.freedesktop.org/notification/latest/protocol.html)

On Windows, the registered app uses native notifications with the shared sound and completion preferences. Clicking a notification while Hydra is running opens its chat. The notification permission action opens Windows notification settings. A portable run without its matching Start Menu shortcut uses the WebView notification path. [Windows notification activation](https://learn.microsoft.com/uwp/api/windows.ui.notifications.toastnotification.activated)

On macOS, a signed app bundle with Hydra's bundle identifier uses Notification Center for sound, banners and opening the originating chat. Use the notification permission action in Hydra's settings to authorize the bundle or open system settings. The standalone evaluation executable uses the WebView notification path. [Apple notification permissions](https://developer.apple.com/documentation/usernotifications/asking-permission-to-use-notifications)

To build a macOS bundle for notification testing, run `cargo tauri build --features desktop --bundles app --config '{"bundle":{"active":true}}' -- --locked` from this directory with the Tauri CLI and signing identity configured. Launch from the matching Hydra CLI with `HYDRA_DESKTOP_BIN` pointing to the executable under the bundle's `Contents/MacOS`. [Tauri macOS signing](https://v2.tauri.app/distribute/sign/macos/)

On Linux, Ctrl+Shift+B opens Browser in the right panel. Ctrl+T from the desktop shell also opens the Browser panel. Settings → Browser offers separate Hydra and system-browser destinations for web and loopback links. Hydra opens a new tab in the window where the link was clicked. Account sign-in links use the system browser. Tabs support back, forward, and reload. The website menu opens HTTP and HTTPS links or images in a tab in the same window. It copies link and image addresses to the clipboard. Saving an image uses the Browser download policy and the same save dialog as other downloads. **Print…** opens the system print dialog for the current website. **Search Google for selected text** sends the selected page text as a Google query in a new Browser tab. Open the menu with a right-click or Shift+F10. The action reads the selection in that document, including frames on other origins. It is available for selections up to 4,096 UTF-16 code units. **View page source** opens the loaded HTTP or HTTPS response as read-only text in a separate tab. It uses the page’s character encoding and accepts responses up to 8 MiB. Reload and Duplicate reuse the captured response. **Inspect Element** opens the local Web Inspector for the clicked element. **F12** toggles the Inspector for the active Browser tab from the page or Browser controls. The Inspector opens in a separate window and closes with its tab. A user click that requests a new window opens the link in a tab. The new page does not receive the source as its opener. The address bar opens web addresses and searches Google for plain text. Local file paths and unsupported URL schemes are rejected. The browser uses a dedicated WebKit profile. Each Hydra window owns its tabs, and a modal dialog hides the active page while the dialog is open.

**Browsing history** records up to 1,000 HTTP and HTTPS visits from the embedded Browser. WebKit connection error pages are excluded. Reload retries the displayed address, and a recovered page is recorded as a visit. The Browser imports the Electron desktop's saved visits once. Search by page title or address, open a visit in a new tab, or remove it. **Clear saved browsing history** erases the shared record list. Open tabs retain their own Back and Forward entries.

**Clear browsing data** erases the chosen scope from the embedded Browser profile. Site data includes cookies, local storage, databases, and service worker registrations. The cache scope clears WebKit memory, disk, Cache Storage, and cached website icons. All saved browsing data clears WebKit website data and both Hydra history lists. Downloaded files stay on disk.

The Browser bookmark bar shares up to 500 HTTP and HTTPS pages across windows. The star and Ctrl+D toggle the current page. The bar opens a bookmark in the active tab and offers a remove button for each entry. Tabs and bookmarks display a globe in SVG. Rust imports saved Electron bookmarks once and keeps the list and its PNG favicons through data clearing and restart. When the bookmark bar opens, Rust can restore an imported bookmark’s HTTP or HTTPS icon from the Electron profile before visiting the page. A later visit can still supply the favicon if the saved image is unavailable.

From the focused Browser page or controls, Ctrl+T opens a tab, Ctrl+W closes it, and Ctrl+L selects the address. Ctrl+Tab and Ctrl+Shift+Tab cycle tabs, and Ctrl+1 through Ctrl+9 select by position. Ctrl+R or F5 reloads the active page. Add Shift to bypass the cache. Closing the final Browser tab dismisses the panel and keeps the desktop window open. Right-click a tab or press Shift+F10 while it has focus for actions on that tab. Reload and mute can target a background tab. Duplicate opens its current address in a fresh tab. Close other tabs and Close tabs to the right keep the selected target.

The Browser find bar searches the active WebKit tab with Ctrl+F, highlights matches and shows their count. Previous and Next wrap around the page. The bar searches the new page when you switch tabs or reload. Closing the bar clears the search highlights.

Browser page zoom uses 10 percentage point steps from 30% to 300%. The Browser shares each HTTP or HTTPS hostname's zoom across tabs and windows, including different ports, and restores it after restart. Rust reads the Electron profile's saved zoom levels once. Each live WebKit tab owns its mute state.

The Linux Browser applies the saved **Downloads** policy to HTTP and HTTPS downloads. The **Location** setting chooses the download directory. With **Ask where to save downloads** enabled, a save dialog opens after the download is allowed. Automatic saves use a numbered filename when the proposed name is already in use. **Download history** is shared across windows, persists completed and cancelled transfers, and opens completed files through the desktop's associated application. Remove and Clear download history operate on the record list. Rust imports the Electron desktop's saved download records once into its Browser profile and uses the original local file paths.

The Linux **Uploads** setting controls manual selection via a website's file input. Requires approval asks before opening the native picker, Always allow opens it directly, and Block cancels the request. The picker follows the website's file filters and single or multiple selection. Leaving the page or hiding its tab while the picker is open cancels the selection.

**Popout Window hotkey** opens a new chat in the selected workspace or in a task folder when **Default to standalone chat** is on. The setting accepts a modifier combination and a letter, digit, supported function key or Space. CommandOrControl means Command on macOS and Control on Windows and Linux. Windows, macOS and X11 register the shortcut through the OS. On Wayland the desktop portal assigns the keys and the settings row shows the assignment. Clearing the field disables it. [GlobalShortcuts portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.GlobalShortcuts.html)

Selecting Open in new window opens a same-Host session pop-out. Account sign-in buttons use the system browser on Linux, Windows and macOS. Links opened from chat follow the Desktop's link routing. The Browser tool opens its page under an **Agent** tab in the Windows Desktop window displaying the owning conversation. By default each conversation has a persistent WebView2 profile for its Agent tabs. Sites can reuse persistent cookies when you reopen that conversation. **Take over** pauses agent access to that tab until **Return control**. Standalone Web and Headless use Playwright Chromium for the same core tools. See the [migration acceptance checks](PARITY.md) for remaining desktop features and platforms.
