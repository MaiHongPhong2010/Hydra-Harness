# Agent Note: Windows Browser page controls

Status: implemented

## Problem

The Windows Browser navigation bridge cannot advertise all Linux profile managers. A single management flag also hides page operations that WebView2 supports independently.

## Decision

An optional `pageControls` capability enables the shared Find, zoom and mute controls. Windows executes Find through `ICoreWebView2Find`, zoom through the page controller, and audio through `ICoreWebView2_8`. The native tab inventory supplies the acknowledged values. Accelerator callbacks defer COM work until after returning and verify the originating tab is still visible and under manual control.

Find generations discard completion from earlier queries or documents. Website favicons use the WebView2 PNG renderer and a 64 KiB bound. The shell receives a data URL, never an external favicon URL. Document and favicon generations reject late image callbacks.

## Alternatives considered

**Enable the complete management bridge.** Windows would expose controls for profile operations it does not implement. Independent capabilities preserve the existing Linux implementation.

**Read text with injected page scripts and fetch favicon URLs in the shell.** Native Find handles Chromium text search and highlighting. Native favicon rendering avoids trusting website-selected image URLs in the Host renderer.

## Consequences

Find uses the installed WebView2 Find interface and reports a native error if the runtime lacks it. Zoom applies to the requested controller independently of shell zoom. Agent tabs require takeover before Find and zoom can change the page. The native `--page-controls-only` scenario exercises Find counts and navigation, zoom reset, mute isolation and PNG favicons. Playback hardware and actual audible output require a separate runtime check.
