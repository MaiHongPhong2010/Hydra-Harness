# Agent Note: Pending Browser activity in Windows CEF

Status: implemented

## Problem

The Browser tab label identifies the agent's assignment. Users also need to see when the agent has a pending page command, including waits with no pointer motion.

## Decision

The CEF worker ties the activity strip to agent command replies and the displayed tab. Leaving the selected page removes the strip. Returning during a pending call restores it. Teardown discards outstanding activity for the released tab so a delayed reply cannot clear a different task's activity.

The strip uses the worker's [non-interactive layered children](../architecture/2026-12-05-cef-native-pointer-indicator.md). It uses native viewport width and DPI and remains outside page accessibility, screenshot capture, and website hit testing.

## Alternatives considered

An overlay in the web renderer would sit under the embedded CEF child window. Injecting a gradient into the page would expose it to page scripts and change browser captures. An assignment-length highlight would also appear when every command had finished.

## Verification

On Windows, a real GPT-6-Astra Browser task delivered a trusted click and held a text wait. The layered strip occupied the top of Alpha while the wait was pending, disappeared on Beta, reappeared on Alpha, and cleared on takeover. The native pointer remained independently positioned on Alpha. The worker test checks that the strip's gradient uses premultiplied alpha and fades out at the lower edge.

## Consequences

One native strip is allocated for the visible pending tab. The UI can rebuild it after native geometry changes without involving the web renderer, browser protocol, or model.
