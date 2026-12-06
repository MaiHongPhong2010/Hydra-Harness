# Agent Note: Revalidate CEF memory in its source search

Status: implemented

## Problem

Browser `find` projects a subset of the accessibility tree. Its region IDs incorporate the search. Checking a saved record in a different search can mistake a missing projection for a changed source and delete live evidence. A Windows Desktop run with GPT-6-Astra confirmed this when a search for a second inventory item caused recall to delete the first item's record.

## Decision

Persist the search that supplied the evidence and use it to revalidate a recalled record in the current assigned document. Within a recall, reuse each fresh capture across records that share its search. Retain evidence when a capture is incomplete or the verified scope is unknown. An observed change in the original region invalidates the record.

## Alternatives considered

**Require the child to repeat the source search.** This requires the new child to know a previous child's search and adds another observation to its context.

## Consequences

Recall checks at most three candidate records. Queries matching the text redaction rules remain available for verification only when repeated by the caller. Existing records acquire a saved search after a successful verification in the view that supplied them.

## Verification

The Browser lab memory test covers different searches, incomplete captures, navigation and changed sources. The Windows scoped search smoke checks assembled child tool calls, a changed source, and delivery of verified evidence to the parent.
