# Agent Note: Windows Browser navigation result

Status: implemented

## Problem

Wry delivers the generic Finished event after WebView2 completes a failed request. Using that event to save visits allowed Chromium's connection error document into history and left website controls enabled.

## Decision

Use WebView2's ContentLoading error-page bit for the committed document. Match completion to the latest NavigationStarting ID before clearing the busy indicator or saving a visit. The renderer and Agent read the committed document's load failure.

## Alternatives considered

WebView2's IsSuccess also reports some application cancellations and HTTP responses from websites. The [native navigation events](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/navigation-events) expose the committed error document and the navigation ID separately.

## Consequences

The requested address and Reload stay available. Website actions are disabled or refused for a browser-generated error page. The model receives a bounded failure message in page state. An interrupted navigation cannot add a visit for a newer page.
