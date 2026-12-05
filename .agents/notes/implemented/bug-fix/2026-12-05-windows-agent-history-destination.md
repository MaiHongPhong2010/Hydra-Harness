# Agent Note: Windows Agent history approves the resolved destination

Status: implemented

## Problem

Windows exposed manual Back and Forward controls while its Agent tool roster omitted those operations. Authorizing a generic history action before resolving its destination would leave a cross-origin transition absent from the approval description. A successful protocol dispatch also cannot establish that WebView2 committed the requested history entry.

## Decision

The Host resolves the adjacent entry through one fixed native Chromium history read. Its private response contains the owning tab, source document, source entry and destination entry identifiers and URLs. Browsing approval names the resolved destination and tab. After approval, the native operation reads history again and rejects changed entries or documents before sending the navigation command.

The existing exact-origin site rule and Host-port exclusion apply before dispatch. The tab's Agent navigation origin is set to the approved destination during the operation, so an unrelated cross-origin redirect remains blocked. NavigationStarting cancellation, unsuccessful NavigationCompleted and an unexpected resulting entry report failure. Same-document entries are confirmed after HistoryChanged. Temporary event subscriptions and the cancellation callback are removed when the operation ends, and failed navigation stops the owned WebView2 load. The tab's resulting committed origin becomes its normal navigation origin.

The [controlled tab decision](../feature/2026-08-22-active-controlled-browser-tabs.md) continues to own conversation identity, logical selection, cancellation and personal-tab visibility. No history action changes either selection.

## Alternatives considered

**Invoke the manual toolbar action.** Manual history requires user control and carries no destination-specific Agent approval.

**Navigate to a URL copied from history.** Loading a URL creates or replaces navigation entries and loses same-document and forward-history behavior.

**Load the destination to discover its origin.** The request could reach a site before approval. Chromium already supplies the authoritative stored destination.

**Return success after protocol acknowledgement.** Chromium can acknowledge a navigation that its embedder later cancels. The committed entry and native completion event determine the result.

## Consequences

Each history action adds one private target-resolution roundtrip before its existing Browsing decision. History can change during that decision, so a stale approval requires another attempt against the current entry. A page reached before cancellation may already have observable effects; cancellation stops further navigation work and withholds a successful action result.

## Testing

Focused Host tests cover exact destination approval, a rejected cross-origin destination, an exhausted history and malformed private replies. The native parser tests use nonconsecutive entry IDs and history edges. The hidden native fixture exercises two exact loopback origins, Back and Forward aliases, same-document history, denied site access, rejected and accepted destination approvals, takeover and personal-tab selection. Its page receipts independently identify committed pages and history changes. Runtime acceptance requires matching built CLI and native artifacts.
