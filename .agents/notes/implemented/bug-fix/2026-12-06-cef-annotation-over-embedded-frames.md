# Agent Note: CEF annotation over embedded frames

Status: implemented

## Problem

Clicking inside an iframe while the Browser annotation picker was active sent input to the embedded page. The outer document did not complete the annotation and the click could activate an embedded control.

## Decision

The picker owns a hit-testable overlay over the visible tab and skips that overlay when finding the selected element. A click over an iframe selects the frame element. A drag records the viewport region. The picker takes focus for Escape and restores the prior connected element if it still owns focus when the selection ends.

The context menu ties annotation actions to the visible tab and the frame that opened the menu. Chromium maps context-menu coordinates to the root view before delivery. CEF converts the root point to page CSS pixels and requires an iframe hit for subframe quick selections. A changed frame revision invalidates a pending quick selection before the screenshot reaches the draft. [Chromium context-menu coordinate conversion](https://chromium.googlesource.com/chromium/src.git/+/158b9ca49448c359813b56e0809ffad6a60f0e26/content/browser/renderer_host/render_frame_host_impl.cc#9767)

## Alternatives considered

Running a picker in every embedded document would require coordinating pointer gestures and cleanup across renderer processes. A picker in the top document can capture the visible frame and permit one crop across multiple frames.

## Verification

In the Windows CEF Browser, a trusted click and drag over a cross-origin iframe create separate element and region drafts without activating the iframe button. The real model reads a canvas-only code from the PNG paired with the user's annotation comment. The Chromium regression checks element selection, region selection, Escape and the return of normal page input.

## Consequences

Frame element previews use the embedding element's title. The user's screenshot setting controls the crop attached to the draft.
