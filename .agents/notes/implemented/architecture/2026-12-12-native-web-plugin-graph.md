# Agent Note: Publish effective native Web plugin changes

Status: implemented

## Problem

Native Host packages include the Web HMR client. The previous Host removed it from the boot graph and served `/plugins/events` as an absent asset. A settings change and the resulting Web controls therefore could not update together. DeepSeek sends a complete graph on subscription and updates it when the running composition changes. [DeepSeek PluginEvents service](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/client/hmr/src/plugin-events.ts#L39-L92)

## Decision

The native provider registry owns one effective snapshot for message feedback, session log export, suggested prompts and DeepSeek chat import. Their Host entry points use the snapshot for request admission. An accepted operation keeps the inputs its owner captured. The settings RPC applies the snapshot after publishing the durable change. One Web Host task also observes validated profile-file changes and serializes application with settings RPC writes.

The initial HTML and `/plugins/events` project the same ordered graph from the staged artifacts, selected directory picker and effective provider snapshot. Removed dependencies withdraw their consumers transitively. Revisions derive from the projected entries. A loopback subscriber sees a full current graph followed by distinct graph changes. Dropping the stream releases its receiver. Host shutdown joins the profile observer.

The package uses the existing Hydra client HMR frames. Native HTML selects a WebSocket on the same path, and the Node browser client continues to use EventSource. The browser reuses its loader's serialized contribution updates. The Host validates the declared HMR bundle, checks its packaged revision in the default mode and limits the graph stream to loopback requests from the served origin.

Development bundle polling uses one Host catalog for the bytes served at a revision URL and the graph advertised to each subscriber. The catalog seeds actual staged bytes when polling is enabled. It reads only declared client entry paths through confined file handles and accepts a replacement after two consistent metadata observations. It retains the previous accepted revision while publishing the new one. The WebSocket projects each accepted revision in a full graph. The SSE stream also sends legacy rebuild hints after the corresponding graph. Reconnection reconciles retained entries from the current graph.

The startup HTML uses the same accepted URLs in the boot graph and in its early script tags. The module table bootstrap stays bound to its current document. A new document loads the current bootstrap and runtime revisions. An ordinary client plugin swaps through the existing Cordis lifecycle.

## Alternatives considered

**Expose saved enablement in the Web graph.** A pending startup provider could then lose its controls while its running Rust service still accepts work.

**Restart the browser after an enablement action.** This would rebuild the entire conversation UI and leave other windows on a stale composition.

**Use another native SSE stream.** Chromium shares a limited HTTP/1 request pool across local tabs. Two native tabs already hold Device Hub and Connector Account streams. One additional request per tab filled that pool and blocked ordinary RPCs. An upgraded graph WebSocket leaves HTTP slots available. Evidence at `E:/Hydra-Build-Test/tmp/hydra-client-hmr-capacity-APAGb2/receipt.json`.

**Hash the file again on every asset request.** Polling and serving could observe different generations under one revision URL. Serving accepted bytes from the catalog also permits a live tab to finish fetching the previous revision after the observer publishes its replacement.

## Consequences

The four admission-based providers and their Web contributions change together across every Agent preset. Startup-owned providers retain their pending-restart behavior. Development polling covers built JavaScript for declared Web plugins. Rust source replacement and external Cordis package recomposition require additional lifecycle support. [Native settings](../../../../apps/desktop-rust/README.md#native-plugin-composition)

## Verification

The [native HTTP replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-plugin-graph.rs) verifies matching HTML, SSE and WebSocket baselines, live changes, dependency withdrawal, profile-file edits, reconnect, provider admission and origin checks. Packaged Chromium verified that two tabs in one context and a third tab in a separate context can call the Host while their WebSockets stay open. All four Web contributions update without a page reload. Evidence at `E:/Hydra-Build-Test/tmp/hydra-client-hmr-browser-yMVhoo/receipt.json`.

The packaged development replay replaces real Suggested Prompts bytes, interrupts one tab's graph socket and verifies that the reconnect baseline updates its running document. It also checks exact revision bytes, disable and re-enable during a rebuild, and two current bootstrap revisions in newly opened Chromium documents. Evidence at `E:/Hydra-Build-Test/tmp/hydra-client-hmr-rebuild-browser-V8b8uX/receipt.json`.
