# Agent Note: Windows cross-origin iframe form approval

Status: implemented

## Problem

An approved Windows Agent tab can embed a form served by another origin. Permission for the top document does not authorize writing to the embedded form, and the iframe can navigate while the user considers an approval.

## Decision

An explicit form selector with one iframe owner addresses a visible, loaded direct-child HTTP(S) iframe. A cross-origin target requires one-use approval for its effective origin, including when Browsing is Allow. The browser resolves the owning iframe and checks its effective origin before asking. The native permit binds the exact requested fields, tab, connection, both document loaders, iframe owner and control revision. It is consumed once. Native dispatch resolves those identities again and checks the current site policy before writing. Opaque origins and blocked sites cannot receive permits. [Nested selectors](2026-12-06-windows-nested-iframe-forms.md) extend these checks to each owner and document on the selected path.

The Host uses the owning conversation's existing cancellation signal while awaiting the decision. Takeover cancels the decision and revokes the permit. CDP calls stay within the selected page and its resolved direct child. The [same-origin path](2026-12-06-windows-same-origin-iframe-forms.md) retains its existing field verification and find scope.

## Alternatives considered

**Inherit permission from the top page.** This gives an embedding origin authority over a different form provider.

**Approve an iframe URL alone.** The same URL can load a replacement document after approval. The loader, owner and tab identities distinguish the approved target.

## Consequences

Agent actions can type or select in an approved direct child. Snapshots and Find keep their existing scope. A repeat action or a changed target requires a new approval. Earlier fields can have effects when a later field is rejected, as in same-origin batches.

## Testing

The [hidden WebView2 fixture](../../../../apps/desktop-rust/tests/browser-native-frame-forms-smoke.mjs) verifies rejection, one-use approval for a standard field and trusted text input in a cross-site editor. The nested cases confirm denial when an ancestor navigates before approval is accepted. The fixture checks the assigned tab beside a personal tab and replays all tool results and their durable flags.
