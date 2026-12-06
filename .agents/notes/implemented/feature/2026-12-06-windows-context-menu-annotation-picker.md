# Agent Note: Windows website menu annotation picker

Status: implemented

## Problem

The Windows website menu offered immediate element annotation. Opening the picker for a region required using the Browser toolbar.

## Decision

The website menu issues a one-use selection tied to the source tab, document and conversation. **Annotate** focuses that WebView and starts the interactive picker. **Quick annotate** keeps the menu point and validates its scale before selecting.

## Alternatives considered

Dispatching a later toolbar click would use the toolbar's then-active tab. The native menu selection retains the original source through the asynchronous screenshot preference lookup.

## Consequences

Both commands use the chat draft and screenshot preference of the validated selection. Navigation, visibility changes and loss of manual control can expire the menu selection before the picker opens.
