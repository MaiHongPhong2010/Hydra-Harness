# Native CEF Browser

Status: completed
Updated: 2026-12-12

## Objective

Run Agent tabs on the Windows x64 CEF worker from Rust Desktop and Rust Host without a Node runtime. Compare Host costs and verify the model-facing tool catalog and delegated operation paths.

## Completed

- [x] Integrate the supervised worker and private tab surface, Host port isolation, session permissions, cancellation, takeover and per-conversation data.
- [x] Reduce repeated preset work, share the final durable step write where possible and use compact observations only with a retained baseline.
- [x] Exercise all 41 default tool names on CEF, five opt-in debugging names, PageAgent and the Browser Lab parent and child.
- [x] Package the Windows release separately and compare scripted workloads. Check direct, PageAgent and delegated tasks against the current profile's selected provider using disposable settings.

## Ownership

See the [decision](../notes/implemented/architecture/2026-12-12-native-cef-browser.md) and [launcher guide](../../apps/desktop-rust/CEF.md). The package at E:/Hydra-Build-Test/current/native-cef-rust-20261212 uses the release executables and CEF 158. The installed Desktop, WebView2 default and standalone Node preview remain separate.

## Verification

187 focused Rust Desktop, Host and HTTP tests, 15 worker tests, 6 supervisor tests and 28 documentation gates passed. The package fixture and launcher smoke passed. The native WebView2 smoke passed. The reserved-port fixture saw no protected requests. Six packaged CEF scenarios ran 126 parent calls, including intentional denials, without Node on PATH. No owned processes remained. The live direct, PageAgent and Browser Lab checks each got a server-side click confirmation. Temporary credential files were removed.

Host comparison used six runs per variant and 60 clicks per variant. Rust CEF returned HTML in 63.30 ms and used 31.35 MiB working set versus Node CEF's 2987.60 ms and 269.97 MiB. With the real worker on a 50-link page, 20 clicks per Host gave medians of 608.38 ms for Rust and 575.38 ms for Node. The search label filter reduced truncated captures from 11 per session to zero. Evidence and scripts are under E:/Hydra-Build-Test/current/tmp/cef-phase2-20261212.

## Limits

Tool names include aliases. The assigned-tab interface has 32 operations and only a subset ran end to end. The private fixture covers local sites on Windows x64. Chromium reported a Network Service restart and a window-class shutdown warning. No full CI, external login migration or exhaustive crash testing was performed.
