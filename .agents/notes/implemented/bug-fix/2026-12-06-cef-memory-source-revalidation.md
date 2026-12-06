# Agent Note: Revalidate CEF memory in its source search

Status: implemented

## Problem

Browser `find` projects a subset of the accessibility tree. Its region IDs incorporate the search. Checking a saved record in a different search can mistake a missing projection for a changed source and delete live evidence. A Windows Desktop run with GPT-6-Astra confirmed this when a search for a second inventory item caused recall to delete the first item's record.

## Decision

Persist the search that supplied the evidence and use it to revalidate a recalled record in the current assigned document. Within a recall, reuse each fresh capture across records that share its search. Retain evidence when a capture is incomplete or the verified scope is unknown. An observed change in the original region invalidates the record.

If the saved search still identifies the changed region, return a redacted excerpt of that region as refreshed evidence. A completed task must cite its evidence ID and pass the final fingerprint check before the replacement is stored. Its saved steps come from the current task.

## Alternatives considered

**Require the child to repeat the source search.** This requires the new child to know a previous child's search and adds another observation to its context.

## Consequences

Recall checks at most three candidate records. Queries matching the text redaction rules remain available for verification only when repeated by the caller. Existing records acquire a saved search after a successful verification in the view that supplied them.

## Verification

The Browser lab memory test covers different searches, incomplete captures, navigation, changed sources and redaction. The Windows scoped search smoke checks assembled child tool calls and delivery of refreshed evidence to the parent. A live GPT-6-Astra Browser task retrieved the new stock code in one `recall` call. Preview 46 required `recall`, `find` and `evidence` for the same change.
