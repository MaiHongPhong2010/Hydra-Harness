# Agent Note: CEF screenshot permission checks cover loaded frames

Status: implemented

## Problem

An agent screenshot represents the compositor output of the whole tab. A cross-origin frame can still be loaded when its site access rule changes to Block. The screenshot must respect the same explicit site block as other Browser reads of that frame.

## Decision

Both CEF agent screenshot routes enumerate the current CEF frames and check their origins before capture and before returning the PNG. Frame creation, detachment and document commits invalidate an in-flight capture. The user annotation capture still follows its own active-page and screenshot settings. [CEF browser frame enumeration](https://github.com/chromiumembedded/cef/blob/master/include/cef_browser.h)

## Alternatives considered

**Mask only frame rectangles.** Reliable masking needs compositor geometry for embedded documents, transforms and clipping. The Browser can refuse an agent screenshot of the affected tab using the browser's owned frame list.

## Consequences

A loaded frame with a site access block prevents the agent from capturing that tab, including cropped screenshots. A tab without a loaded blocked frame remains available for capture. The agent may use other authorized Browser tools to read the allowed document.

## Verification

The private Windows site permission fixture loads a cross-origin frame, applies its exact-origin block and checks the screenshot denial before verifying a PNG capture on the allowed document. Windows Desktop verification exercises both agent entry points with the account and model configuration from an isolated Hydra profile.
