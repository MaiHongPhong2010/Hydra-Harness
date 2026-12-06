/** Browser operations, bounded observations, and failure codes shared by providers. */

/** One controlled tab exposed to the model. */
export type BrowserTabState = {
  /** Stable id used by tab actions for this browser window. */
  id: number
  /** Address currently loaded in the tab. */
  url: string
  /** Latest document title. */
  title: string
  /** Whether the tab's main frame is still loading. */
  status: 'loading' | 'complete'
  /** Whether this is the default target of page actions without an explicit tab id. */
  active: boolean
  /** Whether this owned tab is selected in the desktop Browser panel, when reported by the provider. */
  panelSelected?: boolean
}

/** Live identity of one controlled page without an accessibility snapshot. */
export interface BrowserPageIdentity {
  /** Address currently loaded in the page. */
  url: string
  /** Current document title. */
  title: string
  /** Controlled tab that supplied the identity. */
  tabId: number
  /** Default controlled tab for actions without an explicit tab id. */
  activeTabId: number
  /** Whether the tab's main frame is no longer loading. */
  settled: boolean
}

/** Bounded semantic changes observed between two settled page states. */
export interface BrowserUiChanges {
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

/** Accessibility snapshot of the controlled page with stable action refs. */
export interface BrowserState {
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
  /** Default controlled tab for actions without an explicit tab id. */
  activeTabId: number
  /** Whether the readiness wait completed; metadata-only reads report native loading/dialog state. */
  settled: boolean
  /** Host timestamp for evidence ordering. */
  capturedAt: string
  /** Semantic DOM changes since the previous settled state, when any. */
  uiChanges?: BrowserUiChanges
}

/** Optional projection controls for a model-facing accessibility snapshot. */
export interface BrowserSnapshotOptions {
  /** Exact accessibility ref (`e12`) or a unique CSS selector. */
  target?: string
  /** Maximum accessibility-tree depth below `target`. */
  depth?: number
  /** Include viewport-relative element boxes in indexed lines. */
  boxes?: boolean
}

/** Rectangle captured from a controlled page in CSS pixels. */
export interface BrowserScreenshotClip {
  x: number
  y: number
  width: number
  height: number
}

/** Optional capture mode for a controlled-page screenshot. */
export interface BrowserScreenshotOptions {
  fullPage?: boolean
  clip?: BrowserScreenshotClip
}

/** Transient PNG of a controlled page capture. */
export interface BrowserScreenshot {
  /** Encoded image type. */
  mediaType: 'image/png'
  /** Canonical base64 PNG, consumed before a model-facing result is persisted. */
  data: string
  /** Exact encoded PNG byte length. */
  bytes: number
  /** Captured image width after bounding. */
  width: number
  /** Captured image height after bounding. */
  height: number
  /** Controlled tab captured by the provider. */
  tabId: number
  mode: 'viewport' | 'full-page' | 'clip'
  clip?: BrowserScreenshotClip
  /** CSS viewport and captured rectangle, relative to that viewport before PNG scaling. */
  coordinates?: {
    viewport: { width: number; height: number }
    region: BrowserScreenshotClip
    /** Capture-time mapping requires a fresh viewport image before coordinate input. */
    requiresFreshViewport?: true
  }
  /** HTTP(S) page address when captured. */
  url: string
  /** Document title at capture completion. */
  title: string
  /** Host timestamp for evidence ordering. */
  capturedAt: string
}

/** Outcome of one action, as PageController reports it. */
export interface ActionResult {
  success: boolean
  message: string
  /** Actual text selected by select_text after the final native selection update. */
  selectedText?: string
}

/** One bounded history-search result exposed to an approved model call. */
export interface BrowserHistorySearchEntry {
  url: string
  title: string
  visitedAt: string
}

/** JSON value accepted in bounded CDP parameters and results. */
export type BrowserJsonValue = null | boolean | number | string | BrowserJsonValue[] | {
  [key: string]: BrowserJsonValue
}

/** One bounded raw CDP command result. */
export interface BrowserCdpCommandResult {
  method: string
  result: Record<string, BrowserJsonValue>
}

/** One approved CDP event in a cursor-based read. */
export interface BrowserCdpEvent {
  sequence: number
  method: string
  params: Record<string, BrowserJsonValue>
  receivedAt: string
}

/** Bounded cursor page of the current tab's approved CDP events. */
export interface BrowserCdpEventPage {
  events: BrowserCdpEvent[]
  nextSequence: number
}

/** One field a Hydra fill action types, resolved by index or visible name. */
export interface BrowserFillField {
  /** Element index from the latest snapshot for this tab. */
  index?: number
  /** Visible label, accessible name, placeholder, or id when index is omitted. */
  name?: string
  /** Observed Playwright ref or unique CSS selector instead of index/name; chain with " >> " to reach inside an iframe. */
  target?: string
  /** Text that replaces the field's current value. */
  text: string
}

/**
 * One page-local or tab-lifecycle action accepted by the browser seam.
 * `tabId` pins a page-local action to one tab; omission captures the selected
 * tab when the provider receives it.
 */
export type BrowserAction =
  | ((
    | { method: 'get_browser_state'; snapshot?: BrowserSnapshotOptions }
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
    | { method: 'find_element'; query?: string; text?: string; regex?: string; frame?: string }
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

/** One action's report plus the page as it stands afterwards. */
export interface BrowserOutcome {
  /** Absent for a plain state read, which does nothing to the page. */
  action?: ActionResult
  /** Trailing page read failed after the action reported its result; state contains only live metadata. */
  observationError?: string
  state: BrowserState
}

/** Machine-routable embedded-browser failures. */
export type BrowserErrorCode =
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
