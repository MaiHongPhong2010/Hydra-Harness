# Agent Note: Save a Windows Browser page as PDF

Status: implemented

## Problem

In a personal WebView2 tab, saving a page as PDF requires opening Print and selecting a PDF printer.

## Decision

**Save as PDF…** opens an owner-bound Windows file chooser from the [website menu](../../../../apps/desktop-rust/src/browser_platform_page_menu.rs). When the chooser returns a path, the native app confirms that the same personal tab and document are still visible before invoking [WebView2 PrintToPdf](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2_7#printtopdf) on that tab.

## Alternatives considered

**Use Microsoft Print to PDF through Print.** This path depends on a configured printer and requires the print preview.

**Use a PDF stream.** A stream requires the app to handle PDF data and file writes. WebView2 can write directly to the path selected in the native chooser.

## Consequences

The user selects the destination and confirms any replacement in the file chooser. Cancelling returns to the selected tab without writing a PDF. WebView2 owns PDF rendering and signals write failure to the desktop.

## Verification

In the visible Windows app, the installed baseline opened WebView2 print preview. The candidate opened the dedicated chooser from a physical right-click, added the PDF extension to the chosen name, and wrote a one-page PDF containing the fixture's text. A second attempt with a different path was cancelled and left the path absent.
