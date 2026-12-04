# Agent Note: Windows agent screenshot extents

Status: implemented

## Problem

Windows Agent tabs accept viewport screenshots. The shared tool schema infers screenshot extent support from the provider's tool allowlist, so it cannot advertise the full-page and clip options independently of other browser actions.

## Decision

The Browser provider declares whether it accepts full-page and clip options. The Windows bridge uses WebView2 CSS layout metrics for the selected Agent tab. Full-page capture uses its scrollable content bounds. Clip coordinates are relative to the visible viewport and must fit within it. The bridge scales large captures, bounds PNG dimensions and bytes, and checks the document revision, URL, and takeover state around capture.

[Browser control expansion](2026-09-26-browser-control-expansion.md) records the corresponding Electron behavior.

## Alternatives considered

**Expose arbitrary capture parameters.** Rejected because the three evidence extents need only fixed browser commands and bounded numeric geometry.

**Derive screenshot options from the complete tool list.** Rejected because tool availability does not define the options of an available tool.

## Consequences

The Windows Agent can capture long documents and visible regions from its assigned tab. Standalone Web and Headless continue to offer viewport screenshots.

## Verification

The tool registration test covers both extent capability values with a restricted tool list. The Windows Agent runner checks all three PNG modes in a real tab and verifies that an out-of-bounds clip produces no output file. The Rust region test also checks a scrolled viewport and rejects invalid input.
