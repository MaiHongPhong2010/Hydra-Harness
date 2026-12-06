# Agent Note: Hidden CEF worker shutdown acceptance

Status: implemented

## Problem

Desktop shutdown reports a CEF marker before `cef::shutdown` runs. A failure after that marker does not identify whether the worker process, its pipe, or Desktop's resource cleanup exceeded its deadline.

## Decision

The lab has a direct Windows worker fixture with an unpresented parent window on a private Windows desktop and disposable profiles. The user's desktop is never switched. It tests idle closure, creation of another tab and a private cache-clearing browser, cancellation of a pending location prompt, and closure while that prompt remains pending. The prompt is never granted. The fixture checks its owning HWND, samples visible worker windows and foreground ownership, and records marker arrival, OS exit, pipe EOF and profile removal independently. A benign observer on the same private desktop queries the worker's native active and focused HWNDs at startup, after browser creation and during the pending prompt. Both must remain null. Windows refuses that query from another desktop.

The existing [disposable profile paths](../bug-fix/2026-12-05-cef-disposable-profile-paths.md) decision continues to govern short Windows fixture paths. Each test records the selected executable and adjacent DLL hashes so a rebuilt diagnostic worker is distinguishable from an extracted release.

The Site Permissions fixture uses the same private launcher to compare live `navigator.permissions` and `Notification.permission` values with configured allow, block and reset decisions. It exercises notification approval, refusal and dismissal, location refusal and dismissal, takeover with stale replies, and shutdown with a pending notification question. It only queries granted location state; its page refuses location acquisition when that state is granted. The authored page contains no native notification construction, guards its notification constructor and disables workers. Persistence acknowledgement comes from the test driver, so Host settings-file persistence remains independently unverified.

The fixture also checks Chromium's notification-denial cooldown: resetting site settings does not immediately permit another prompt in that document. A browser navigation starts the next document before another decision is requested, following the [pinned Chromium behavior](https://github.com/chromium/chromium/blob/158.0.8127.89/components/permissions/README.md#automatic-actions).

The Desktop policy fixture uses the installed Desktop and CLI with a Host that includes the policy smoke scenario. A separate Host test overlay is identified in the receipt when the installed Host lacks that scenario. The launcher starts Desktop suspended on its private desktop, assigns an owned kill-on-close Job and resumes it only after assignment. A benign Python-to-Node child chain verifies desktop inheritance first. Both Desktop phases require normal exit and no remaining Job processes before cleanup. The input desktop is monitored for owned visible or foreground windows; unrelated user activity is not controlled.

This assembled fixture mediates refused location and granted notification decisions through the actual Host. It checks live page state and the serialized permission file, confirms a second origin does not inherit those decisions on the same assigned tab, and rejects a late grant after takeover. A second Desktop launch on the same disposable home and loopback origin verifies restored decisions. Granted location is queried without acquisition, and the authored page prevents notification construction.

The assigned-tab input fixture reuses the same private Desktop launcher and the existing agent-pointer controller scenario. Its loopback pages report native pointer and keyboard events independently from controller success responses. Selected user tab B must remain free of input while the controller operates assigned tab A. A pending conditional wait, a revoked client and an old observed index distinguish cancellation, authority revocation and observation invalidation; a fresh controller must recover on the same page. The server observes the page's pending fetch close unfinished after takeover, and the page reports its fetch error. A subsequent heartbeat releases an authored condition only after the old wait has rejected. This verifies successor observation of a new condition, not an old approval arriving late. This fixture uses neither global Windows input nor an injected cursor overlay. Its `agent-input` selector uses Desktop's generic browser smoke route because Windows denies the interactive route's `GetCursorPos` query on a non-input desktop. The interactive `agent-pointer` OS-pointer check remains separate. Lightweight receipt checks reject wrong-tab events, synthetic pointer events and missing recovery, but live runtime acceptance requires an actual Desktop receipt.

## Alternatives considered

**Infer completion from the marker.** The marker precedes CEF shutdown and cannot establish process exit or pipe closure.

**Use the Desktop Site Permissions smoke alone.** Its permission, presentation and Host lifecycle cover additional behavior. The direct fixture isolates worker closure while that full acceptance run remains independently necessary.

**Deliver a Windows notification on a private desktop.** System notification delivery is not proven to stay on that desktop. Permission approval and actual page state can be verified without constructing a notification.

**Run an unpresented worker on the user's desktop.** A continuously sampled probe observed the worker's hidden `HydraCefLab` HWND gaining foreground ownership during startup. A private desktop contains that activation and checks the [native focus policy](../bug-fix/2026-12-05-cef-native-focus-ownership.md), while foreground behavior on the user's desktop remains a separate acceptance requirement.

## Consequences

The [CI launch decision](2026-12-07-windows-cef-ci.md) governs standard-user tokens for the assembled Desktop fixture; direct worker launches retain their caller's token.

The direct worker fixtures use only Python's standard library and a Windows CEF runtime. The assembled fixture also needs Desktop, its compatible CLI/Host, Node.js and WebView2. None needs a model, provider account or capture device. The assembled policy path verifies Host persistence and graceful lifecycle within existing product deadlines. Foreground behavior on the user's desktop, physical input, notification display, location delivery and granted device access still require separate acceptance.
