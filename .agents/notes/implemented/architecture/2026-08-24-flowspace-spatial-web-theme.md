# Agent Note: Shared workspace theme and vector controls

Status: implemented

## Problem

The web client needed a calmer, more legible visual hierarchy across the main workspace, dense panels and settings. Low-contrast captions and font-dependent action symbols made controls difficult to distinguish.

## Decision

`ui-theme` defines the original warm gray workspace surfaces and blue accent in `src/styles/design-platform.css` and maps it through the existing `--dsw-alias-*` layer for both body theme states. `src/styles/base.css` owns the shared radius, focus-ring, and quiet-motion values, and `gradient-shadow-text.css` supplies the restrained elevation tiers.

Feature packages continue to use their existing CSS Modules. The main frame, sidebar session rows, conversation document, composer, tool rows, code and terminal cards, settings panel, and trajectory cells consume shared semantic values. Controls use the [shared icon rules](../../../../docs/web-styling.md#icons). The canvas, field and button colors resolve through the same theme state. Tool activity uses opacity and transform-only presentation motion, and reduced-motion users receive zero-duration theme transitions.

Both modes use the same blue for primary actions. Surface and text colors follow the light or dark palette. The seven-color Hydra mark retains its own colors in both modes.

The four standalone remote access pages render without client assets. They embed the same light and dark palette in their HTML and follow the system color scheme. Review both widths and palettes when the client theme changes.

## Alternatives considered

**A second theme stylesheet or component framework.** The existing static-to-semantic token system already provides light and dark ownership, so another global layer would duplicate theme state and weaken CSS Module boundaries.

**A component rewrite for layout control.** The existing slot owners supply state, actions and accessible names. CSS Modules adapt layout to the available panel width. The desktop right panel follows the window until the first explicit resize, which preserves the user’s chosen split.

## Consequences

The icon set and theme can evolve without changing plugin composition. Replacing site favicons with a shared globe removes site-specific imagery in tabs and bookmarks. The control gate detects direct text icons and embedded icon images. Browser replay checks control geometry, theme colors, the settings panel at narrow widths and reduced-motion logo behavior.
