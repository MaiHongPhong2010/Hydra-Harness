# Agent Note: View the original Browser page source on Windows

Status: implemented

## Problem

On Windows, **View page source** could fail with WebView2 error 0x80070057. Enabling the CDP Page domain alone retrieved the response but left the source tab blank.

## Decision

The [Windows page menu](../../../../apps/desktop-rust/src/browser_platform_page_menu.rs) enables the Page domain before reading the cached main-document response. It sets the escaped source on the blank document of a new personal tab using CDP. A failed render discards the new tab. Reload and Duplicate reuse the same captured HTML.

## Alternatives considered

**NavigateToString.** WebView2 limits the HTML string to 2 MB. Rendering in the blank document supports the viewer's existing size limit and requires no navigation handler exception.

**Serialize the rendered DOM.** The rendered page can contain JavaScript edits. The viewer shows the main-document response including its original comments and markup.

## Consequences

The source viewer accepts cached text up to 8 MiB. It renders page markup as text. Navigation to a website uses the regular Browser address checks.

## Verification

The visible Windows app reproduced 0x80070057 with and without a URL fragment. The corrected app displayed the source comment and the original element text while the website displayed JavaScript-modified text. Reload and Duplicate kept the source. The loopback server recorded one request per original address. The viewer displayed the end marker of a 2,430,160-byte response.
