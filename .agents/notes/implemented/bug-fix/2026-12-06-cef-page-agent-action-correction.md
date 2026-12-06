# Agent Note: Ask PageAgent for a valid action after an invalid reply

Status: implemented

## Problem

GPT-6-Luna completed a form submission in the Windows CEF preview and read the confirmation page. It returned the verified receipt in plain text. PageAgent reported an error after the submission had succeeded, so the chat could interpret the error as a reason to try the entire task again.

## Decision

When the selected model returns a malformed action, PageAgent keeps the assigned tab and requests one correction with a fresh observation. The correction explains that the rejected reply executed no browser action and asks the model to use `AgentOutput` for the verified result. A second malformed reply ends the task and releases the tab. A valid action restores the correction allowance for the next step.

## Alternatives considered

**Treat a plain-text reply as completion.** That would let the model mark a task successful before dispatching an action or observing its result.

## Consequences

The correction renews observation indexes and counts toward the existing step limit. It uses the model route pinned when the task began. Ambiguous output executes no action. A later valid reply is evaluated against the current document and tab ownership before it can act.

## Verification

The Windows PageAgent fixture observes one trusted click after a plain-text reply and rejects two ambiguous replies without clicking. The real GPT-6-Luna test submits a local form once, observes the receipt, and retrieves the terminal status through the owning session while another tab is selected.
