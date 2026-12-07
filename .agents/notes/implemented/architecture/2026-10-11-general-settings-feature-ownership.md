# Agent Note: General Settings and feature ownership

Status: implemented

## Problem

General Settings needs related controls that affect composer behavior, live execution, storage, and native windows. A second aggregate configuration store would duplicate the feature owners' values and bypass their validation, revisions, or lifecycle. Some controls cannot execute in a Web browser, and changing a default alone cannot establish that every live chat accepted it.

## Decision

The Settings modal projects searchable contribution labels into six typed General groups. Each feature registers its own namespace and acknowledged mutation through the existing Host settings mirror. Scalar controls save individually; Models and Plugins editors retain their existing Save/Discard behavior. Unavailable saved choices stay visible with an explanation. Desktop capabilities contribute their controls only through a trusted preload.

Onboarding can suggest an initial Settings section after its asynchronous provider check. The modal retains a page the user has already selected, including while the check was in progress.

Permission selection combines a persisted global default with an explicit live-session broadcast. Each compatible live agent uses the existing preset setter, which records the permission, sandbox, and approval facts. Archived and cold sessions are outside the broadcast. Each target reports its own result; a repeated selection retries failures. This extends the UI behavior in [permission defaults](../feature/2026-07-31-permission-default-for-new-sessions.md) while preserving that note's logged execution-policy guarantee.

Optional-plugin disablement rejects new tool, skill, and hook work immediately, waits for owned leases to drain, then removes optional contributions. Hook and MCP registry invariants compare live status with both the common policy and each record's desired state; an individually enabled record is stopped while common policy suspends it. Required functionality is classified separately from restart-only `pluginType: core`; required modules and their dependency closure remain mounted. Required and optional group members project separately. The common switch preserves every plugin's individual enablement choice. Host graph frames update browser module routes and reconcile client entries through the existing serialized reload queue, including enablement after a disabled startup.

Task workspaces have validated filesystem roots and durable workspace ids but appear outside the project groups. Every projectless chat receives its own directory; changing the root affects new chats. Project pickers omit task workspaces so private chat directories cannot become project choices. The sidebar memoizes that project projection by the accepted workspace list so group-state retention runs only when the list changes. Native and WSL Hosts have separate Hydra homes. Electron owns the launcher choice, verifies a distro's Node and bridge-capable Hydra artifact without installation, and applies a pending choice only after clean shutdown. WSL native commands and browser operations cross the pipes of Electron's owned child, with a launch token; renderer IPC requires a registered Hydra window, its main frame, and the active Host origin.

Session persistence discovers raw or Zstandard encoding per artifact and preserves it through append, resume, and repair. The restart-selected compression preference affects only new session artifacts. Speed enters the logged resolved LLM request through adapter-advertised tier metadata; requested Priority can fall back to Standard when a route does not support it, and provider-reported tier stays distinct from the requested tier.

Suggestions generate one bounded batch from readable workspace files and permitted MCP resources for an empty chat, or an explicit refresh. Auxiliary model inputs and results are logged; choosing a suggestion writes only a draft. Notifications and confetti use live events rather than transcript replay. Desktop deduplicates notification delivery across its windows, and closing its last window owns Host shutdown.

## Consequences

The General shell owns layout and search, not another copy of feature configuration. A save acknowledgement proves persistence; per-session broadcast results, native execution feedback, and provider-reported tiers communicate their separate application outcomes. A rejected native preference restores the Host's current accepted value, including another window's update. Existing PTYs and stored session encodings survive preference changes. Dot notifications have no contribution until Hydra has an owning sender and delivery behavior.

## Alternatives considered

**One GeneralSettings object.** Rejected because it would duplicate values already validated and persisted by feature namespaces and obscure who applies them.

**Update permissions without recording each session.** Rejected because replay could not identify the policy governing later actions. Cold and archived chats retain their existing facts.

**Disable every entry labeled core.** Rejected because restart policy does not identify required product functionality. Explicit required metadata and dependency traversal preserve the running application.

**Translate only terminal commands for WSL.** Rejected because filesystem and subprocess operations would still run in the Windows Host and mix environments. The whole Host runs in the selected distro.

**Transcode existing histories when compression changes.** Rejected because it adds migration and crash-recovery work without changing the requested behavior for new sessions.

## Verification

The locale package's 41 source and component cases reach per-file 100%. The real settings mirror clears the explicit preference for Auto, refuses an unchanged acknowledgement and retains the accepted selection after either Error or text failures. Slot labels use the registered dictionary. These checks do not certify native window behavior.

The skill group's 98 source cases reach per-file 100% across the registry and parser modules. Real common-policy settings block new provider discovery and loads while an already admitted read retains its lease. Drain waits for that read, and re-enabling permits a fresh catalog lookup.

Notification settings retain accepted choices across plugin replacement and reject invalid writes without changing the last accepted value. The API workspace composition rejects arguments to `/confetti` before delivering an effect and does not replay effects on history reads. The combined 13 cases pass with per-file 100% for notification policy and toys. Browser and OS delivery remain separate checks.

The combined core tool and loop suites pass 731 cases across 31 suites with per-file 100% for the tool registry and concrete agent driver. Real settings writes suppress Native dispatch and Code Mode bindings while preserving the presentation transport, then restore them on re-enable. A real two-provider loop records adapter-derived tier markers and removes both effective and requested tier values before proposing the next route. Provider replies and the Code Mode backend are scripted; these cases establish policy and request reconstruction, not provider performance.

The Host inventory's 80 source cases reach per-file 100% for all four coverage metrics. Real temporary package manifests establish required dependency and peer-subpath closure, cyclic dependency termination, bundle isolation, repeated suspension, restart-only restoration and recovery after manifest errors. Private workspace projections require the layer already resolved by the gateway, keeping initial-state keys independent of request defaults.

Suggestion source tests run real agents, scoped services, local filesystem reads and auxiliary model preparation with scripted replies. The 19 cases reach per-file 100% for the suggestion service and verify exact logged input, UTF-8/separator budgets, malformed replies, shared cached batches, scope filtering, deadlines and optional-plugin lease drainage. These checks do not establish real-model suggestion quality or native window behavior.
