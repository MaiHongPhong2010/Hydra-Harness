# Embedded Browser

The [Browser API](../../packages/browser/browser) defines `ctx.browsers`. The [runtime provider](../../packages/browser/browser-runtime) starts a controlled Browser on demand and closes it with the owning agent. [Browser tools](../../packages/browser/tool-browser) publish the schemas supported by the selected provider and render its results.

Source: [`packages/browser/browser/src/types.ts`](../../packages/browser/browser/src/types.ts)

## Runtime selection

Each Host has one Browser provider. The Windows Desktop supervisor creates a private connection to WebView2 and binds Agent tabs to the window that displays their conversation. Standalone Web and Headless use separate Chromium contexts. The Windows CEF preview uses a sandboxed Rust worker through the same provider.

The core tools observe page text and usable controls. Element indexes are valid for the current tab and document. On Windows, the user can take over an Agent tab and suspend Browser operations for that conversation until they return control from the Browser panel. Website views cannot invoke Hydra shell commands or open the local Hydra Host. The core Browser captures viewport screenshots.

The provider applies Browser settings before dispatching operations in an agent's name. The owning conversation receives approval requests when the Browsing rule is set to **Ask**.

## Context cost

Ordinary browser actions keep a per-tab revision and return a structural diff when fewer than half the indexed lines change. Full state reads and navigation remain full snapshots; an empty diff records the revision while retaining the previous indexes. The offline six-scenario benchmark and committed measurements live in [examples/acp-agent/browser-bench](../../examples/acp-agent/browser-bench).

## Page state

`currentPage` reads live metadata without refreshing the accessibility tree. It follows the Browsing policy; an `ask` policy requires an active tool call so background reads fail closed without opening an approval prompt.

```ts type-equiv
/** Live identity of one controlled page without an accessibility snapshot. */
interface BrowserPageIdentity {
  /** Address currently loaded in the page. */
  url: string
  /** Current document title. */
  title: string
  /** Controlled tab that supplied the identity. */
  tabId: number
  /** Tab selected in the visible browser chrome. */
  activeTabId: number
  /** Whether the tab's main frame is no longer loading. */
  settled: boolean
}
```

```ts type-equiv
/** Bounded semantic changes observed between two settled page states. */
interface BrowserUiChanges {
  /** Controls or surfaces newly exposed in the accessibility tree. */
  shown: string[]
  /** Controls or surfaces no longer exposed in the accessibility tree. */
  hidden: string[]
  /** Controls whose disclosure state changed to expanded. */
  expanded: string[]
  /** Controls whose disclosure state changed to collapsed. */
  collapsed: string[]
  /** Existing semantic nodes whose accessible state changed. */
  changed: string[]
  /** Newly focused semantic node, when focus changed. */
  focused?: string
}
```

```ts type-equiv
/** Accessibility snapshot of the controlled page with stable action refs. */
interface BrowserState {
  /** Address currently loaded in the controlled view. */
  url: string
  /** Document title. */
  title: string
  /** Page metrics and scroll position, above the element listing. */
  header: string
  /** Indexed accessibility nodes, `[12]<button>Save</button>` per line. */
  content: string
  /** Scroll hint below the element listing. */
  footer: string
  /** Controlled tabs owned by the requesting agent. */
  tabs: BrowserTabState[]
  /** Tab whose document supplied this snapshot and whose indices are valid. */
  tabId: number
  /** Tab currently selected in the visible browser chrome. */
  activeTabId: number
  /** Whether the readiness wait completed; metadata-only reads report native loading/dialog state. */
  settled: boolean
  /** Host timestamp for evidence ordering. */
  capturedAt: string
  /** Optional fingerprint of the connection and observed document for safe snapshot reuse. */
  snapshotFingerprint?: string
  /** Whether the backend omitted part of the accessibility tree. */
  truncated?: boolean
  /** Semantic DOM changes since the previous settled state, when any. */
  uiChanges?: BrowserUiChanges
}
```

Each `BrowserTabState` in `tabs` has a stable `id`, `url`, `title`, `status` (`loading` or `complete`), and `active` flag.

`header`, `content`, and `footer` arrive already formatted by the Hydra preload. `content` starts from roles, accessible names, and selected states, retains bounded `id`/`href` compatibility metadata, and includes plain page text not represented by an indexed control. The preload's `MutationObserver` waits for a short quiet period after semantic DOM mutations, then compares accessibility lines and reports bounded shown, hidden, expanded, collapsed, changed, and focused entries in `uiChanges`. `@hydraharness/harness-tool-browser` omits only explicitly ignored accessibility nodes, ranks again, then cuts only `content` to the full (`browser_state` / `browser_navigate`) or compact (~4k) budget. Indices stay PageController's because the model projection never renumbers the seam's selector map.

## Actions

```ts type-equiv
/** One field a Hydra fill action types, resolved by index or visible name. */
interface BrowserFillField {
  /** Element index from the latest snapshot for this tab. */
  index?: number
  /** Visible label, accessible name, placeholder, or id when index is omitted. */
  name?: string
  /** Observed Playwright ref or unique CSS selector instead of index/name; chain with " >> " to reach inside an iframe. */
  target?: string
  /** Text that replaces the field's current value. */
  text: string
}
```

```ts type-equiv
/**
 * One page-local or tab-lifecycle action accepted by the Browser service.
 * An explicit `tabId` targets one tab. Without it, the provider uses the tab
 * assigned to the agent or captures the selected tab.
 */
type BrowserAction =
  | ((
    | { method: 'get_browser_state'; snapshot?: BrowserSnapshotOptions; inventoryOnly?: true }
    | { method: 'navigate'; url: string }
    | { method: 'back' }
    | { method: 'forward' }
    | { method: 'press'; key: string }
    | { method: 'click_element'; index?: number; name?: string; target?: string }
    | { method: 'click_at'; x: number; y: number; button?: 'left' | 'middle' | 'right'; clickCount?: number }
    | { method: 'hover_element'; index?: number; name?: string; target?: string }
    | { method: 'drag_element'; startIndex: number; endIndex: number }
    | { method: 'drop'; index: number; filePaths: string[]; data: Record<string, string> }
    | { method: 'resize'; width: number; height: number }
    | { method: 'handle_dialog'; accept: boolean; promptText?: string }
    | { method: 'console_messages'; level: 'error' | 'warning' | 'info' | 'debug' }
    | { method: 'network_requests'; includeStatic: boolean; filter?: string }
    | { method: 'network_request'; index: number; part?: 'request-headers' | 'request-body' | 'response-headers' | 'response-body' }
    | { method: 'upload_file'; index: number; filePath: string }
    | { method: 'input_text'; index?: number; name?: string; target?: string; text: string }
    | { method: 'select_option'; index?: number; name?: string; target?: string; text: string }
    | { method: 'select_text'; index?: number; name?: string; target?: string; startX?: number; startY?: number; endX?: number; endY?: number; duration?: number; start_x?: number; start_y?: number; end_x?: number; end_y?: number }
    | { method: 'find_element'; query?: string; text?: string; regex?: string }
    | { method: 'fill_fields'; fields: BrowserFillField[] }
    | { method: 'scroll'; down: boolean; numPages: number; pixels?: number; index?: number }
    | { method: 'scroll_horizontally'; right: boolean; pixels: number; index?: number }
    | { method: 'wait'; seconds: number }
    | { method: 'wait_for'; seconds: number; text?: string; textGone?: string }
    | { method: 'execute_javascript'; script: string }
    | { method: 'execute_javascript_page'; script: string }
    | { method: 'page_agent_run'; task: string }
    | { method: 'page_agent_status' }
    | { method: 'page_agent_stop' }
  ) & { tabId?: number })
  | { method: 'open_new_tab'; url?: string }
  | { method: 'switch_to_tab'; tabId: number }
  | { method: 'close_tab'; tabId: number }
```

The native worker dispatches tab, input and page operations. CEF reads the Chromium accessibility tree and sends input through its internal DevTools connection. Element references belong to one observed document. Experimental JavaScript and Full CDP require explicit settings and permissions. Explicit PageAgent tasks use the model captured from their owning Hydra session.

Explicit targets are serialized per tab and may overlap across different tabs; switching the visible tab does not retarget them. Navigation, renderer loss, tab closure and takeover invalidate authority for affected pending operations.

```ts type-equiv
/** One action's report plus the page as it stands afterwards. */
interface BrowserOutcome {
  /** Absent for a plain state read, which does nothing to the page. */
  action?: ActionResult
  /** Trailing page read failed after the action reported its result; state contains only live metadata. */
  observationError?: string
  state: BrowserState
}
```

Every `perform` ends with a state read for the same explicit target, or for the selected tab after a lifecycle action. The trailing snapshot is load-bearing rather than convenient: the runtime assigns element indices while it builds the observation, so an action that did not re-read would leave the caller holding indices that address nothing. Navigation, state reads, and tab transitions wait boundedly for Chromium to be idle and usable SPA content to appear; an exhausted wait returns `settled: false` rather than treating an empty shell as final evidence. A navigation, renderer crash, tab close, or window close invalidates the affected indices; in-flight calls reject rather than resolving against a document that no longer exists.

An action the page rejects is not an error. `{success: false, message}` is a fact the caller can act on — a missing index, a `select` with no such option — and only the transport and the process lifecycle throw.

## Settings and profile management

The durable `browser-electron` namespace covers agent control; separate public-web and loopback URL destinations; annotation screenshots; download location and prompting; navigation, download, upload, and model-history decisions; and Full CDP opt-in. Agent control defaults on, both URL classes default to Hydra harness, annotation screenshots default to include, Full CDP defaults off, and every `allow | ask | block` policy defaults to `ask`.

`BrowserSessionService` checks `controlEnabled` at the shared action seam and pushes native-relevant setting changes to every active native controller. Turning control off stops detached PageAgent loops and makes their racing model requests fail with `BROWSER_DISABLED`. Upload always requires a user-literal, absolute, readable regular file; `block` rejects and `ask` delegates to `ctx.approval` with the exact file, HTTP(S) origin, tab, input index, tool-call id, and cancellation signal. Model history search has its own `allow | ask | block` policy and returns at most 20 ledger matches only after any `allowed-once` approval. Every policy denial reports `BROWSER_POLICY_DENIED`.

The desktop intercepts trusted-renderer HTTP(S) links and routes non-loopback and loopback URLs independently to a controlled Hydra harness tab or the system browser; the Hydra harness route still passes navigation policy. Quick annotate emits bounded element metadata. Interactive Annotate emits that metadata for a click or short drag, or bounded viewport-rectangle metadata for a dragged region. The annotation setting includes, asks for, or omits the corresponding bounded PNG that the conversation queues beside the text context.

Full CDP is available only below the deployment's organization ceiling and after a disabled-by-default user opt-in with native risk confirmation. Even then, every raw command or event read needs a fresh approval bound to its tab, origin, and operation, and the native worker rejects cross-target domains and stale targets. Disabling either gate removes the model-facing CDP tools.

Desktop owns its bounded history, downloads, site rules and encrypted autofill data. Removing a ledger entry does not delete a downloaded file. Clearing cache or site data preserves Browser preferences and approved site rules. Password managers expose login metadata and selected contact fields through the native API; password values remain inside native storage. Unavailable secure storage fails closed. Legacy profile import preserves the source files for manual recovery.

## Errors

`BrowserError` carries a stable code so a caller can route on the failure without parsing prose.

```ts type-equiv
/** Machine-routable embedded-browser failures. */
type BrowserErrorCode =
  /** The configured Browser runtime is unavailable. */
  | 'BROWSER_UNAVAILABLE'
  /** The child never reported ready, or died during startup. */
  | 'BROWSER_LAUNCH_FAILED'
  /** The window closed or the child exited while work was outstanding. */
  | 'BROWSER_GONE'
  /** The child accepted the request and never answered. */
  | 'BROWSER_TIMEOUT'
  /** The service is tearing down and will not start new work. */
  | 'BROWSER_DISPOSING'
  /** User settings currently disable agent control of the embedded browser. */
  | 'BROWSER_DISABLED'
  /** One Browser permission setting denied this action. */
  | 'BROWSER_POLICY_DENIED'
```

`BROWSER_UNAVAILABLE` reports a missing Chromium installation or native worker connection. `BROWSER_LAUNCH_FAILED` reports startup failure and retains the worker diagnostic tail. `BROWSER_POLICY_DENIED` identifies operations denied by settings, organization policy or approval.

## The transport

Desktop uses private, supervised IPC. Managed Browser framing sends `{id, method, args}` and receives `{id, ok, result|error}`; diagnostics are not model evidence. Standalone Web and Headless call Playwright Chromium directly. The Host owns permissions, pending operations and model routing for each agent.

## Security

Website views have no Hydra shell bindings. Native Browser workers remain sandboxed and supervised; an embedded website cannot reach the active Host port. Agent input targets the assigned tab and document. User takeover revokes pending agent authority.

The Browser service checks navigation, upload, download and history policy before dispatch. Native site permissions and Full CDP have separate settings. The CEF runtime enforces origin and tab checks at execution, including document changes while approval is pending. Standalone Chromium blocks popups, service workers, file inputs and password entry through ordinary actions.

**The profile carries real SSO cookies** and persists across sessions by design, so a prompt-injected page can act as the signed-in user on any reachable site that profile is authenticated to. Navigation approval reduces accidental cross-origin movement but does not make an allowed or remembered origin trustworthy. This is the same class of exposure as the deferred SSRF protection on `web_fetch`; do not enable the embedded browser where untrusted content can share a profile authenticated to sensitive internal systems.

<!-- BEGIN GENERATED cordis-surface (gen-cordis-catalog.ts) — do not edit between markers -->

<a id="cordis-surface"></a>

## Cordis API

Generated from source by `scripts/gen-cordis-catalog.ts` (verified fresh by `pnpm run verify-cordis-catalog` in doc-sync; regenerate with `pnpm run gen-cordis-catalog`) — the language sides differ only in locale-specific paired document paths. Signature blocks use a `ts cordis-catalog` fence and keep the original source JSDoc; dispatch modes are defined in the [primer](../cordis-primer.md#dispatch-modes), and the framework-inherited `ctx` API lives in [cordis-api/inherited.md](../cordis-api/inherited.md).

<a id="ctxbrowsers--browserservice"></a>

### `ctx.browsers` — `BrowserService`

A provider's controlled tabs and actions, scoped to the owning agent.

```ts cordis-catalog
/**
 * Execute an operation on an owned tab and observe its resulting state.
 *
 * @param owner - agent that owns the tab.
 * @param action - controlled Browser operation.
 * @param execution - tool identity, cancellation and optional snapshot selection.
 * @returns the operation result and the trailing Browser state.
 */
perform(owner: Agent, action: BrowserAction, execution?: BrowserExecutionContext & { captureState?: boolean }): Promise<BrowserOutcome>

/**
 * Read the current page identity without replacing observed element references.
 *
 * @param owner - agent that owns the tab.
 * @param execution - tool identity and cancellation.
 * @param tabId - explicit target, or the selected tab when omitted.
 * @returns current page identity, if the owner has a Browser.
 */
currentPage(owner: Agent, execution?: BrowserExecutionContext, tabId?: number): Promise<BrowserPageIdentity | undefined>

/**
 * Capture a bounded PNG of the selected page.
 *
 * @param owner - agent that owns the tab.
 * @param options - screenshot extent or the execution for a viewport capture.
 * @param execution - tool identity and cancellation.
 * @returns the bounded image and its page identity.
 */
takeScreenshot(owner: Agent, options?: BrowserScreenshotOptions | BrowserExecutionContext, execution?: BrowserExecutionContext): Promise<BrowserScreenshot>

/**
 * Return approved matches from the provider's Browser history.
 *
 * @param owner - agent that owns the Browser history.
 * @param query - title or URL text.
 * @param execution - tool identity and cancellation.
 * @returns the bounded matches permitted by Browser policy.
 */
searchHistory(owner: Agent, query: string, execution?: BrowserExecutionContext): Promise<BrowserHistorySearchEntry[]>

/**
 * Run a provider-supported CDP command after approval.
 *
 * @param owner - agent that owns the tab.
 * @param method - an approved CDP method name.
 * @param params - input to validate for the requested method.
 * @param tabId - explicit target, or the selected tab when omitted.
 * @param execution - tool identity and cancellation.
 * @returns the bounded command result.
 */
sendCdpCommand(owner: Agent, method: string, params: unknown, tabId?: number, execution?: BrowserExecutionContext): Promise<BrowserCdpCommandResult>

/**
 * Read retained CDP events after the supplied cursor if the provider supports them.
 *
 * @param owner - agent that owns the tab.
 * @param options - cursor, limit, method filter, and target tab.
 * @param execution - tool identity and cancellation.
 * @returns the bounded page of events and its next cursor.
 */
readCdpEvents(owner: Agent, options: { afterSequence?: number; limit?: number; method?: string; tabId?: number }, execution?: BrowserExecutionContext): Promise<BrowserCdpEventPage>

/**
 * Close the Browser connection and release its owned tabs.
 *
 * @param owner - agent whose controlled tabs should close.
 * @returns whether an owned Browser was running or starting.
 */
close(owner: Agent): Promise<boolean>
```

Types: [Agent](core.md)

Source: [`packages/browser/browser/src/index.ts`](../../packages/browser/browser/src/index.ts)

<a id="browser-events"></a>

### `browser/*` events

<a id="browserfull-cdp-access--emit"></a>

#### `browser/full-cdp-access` — emit

CDP tool registration can change when the effective policy changes.

```ts cordis-catalog
/**
 * CDP tool registration can change when the effective policy changes.
 * @mode emit
 * @param enabled - whether the deployment and user permit CDP tools.
 */
'browser/full-cdp-access'(enabled: boolean): void
```

Source: [`packages/browser/browser/src/index.ts`](../../packages/browser/browser/src/index.ts)
<!-- END GENERATED cordis-surface -->
