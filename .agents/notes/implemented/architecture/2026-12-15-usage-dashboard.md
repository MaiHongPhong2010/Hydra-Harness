# Agent Note: Daily usage by workspace and request route

Status: implemented

## Problem

A session can span multiple calendar days, change providers and receive several observations of the same model call. Its last modification date cannot identify when each call ran. Loading chat history into Settings would also depend on transcript pagination.

## Decision

The [native ledger](../../../../apps/desktop/src/host_usage.rs) and [token meter](../../../../packages/llm/token-meter/README.md) publish a sparse daily projection alongside the original model totals. Each step contributes its last reported input including cache reads and writes, and its reported output including reasoning. Replacing a sample also replaces its day and route. The day comes from the sample time in the Host's local time zone. Existing native logs replay through the same ledger. The Node projection registry rebuilds missing checkpoints.

The [Usage dashboard](../../../../packages/client/ui-conversation/src/client/settings/UsageSection.tsx) groups listed sessions by their recorded working directory. Missing directories share one group. The filter and distribution use the recorded session title because the runtime display fallback can expose a generated folder name. Lifetime usage determines the leading session in a shared directory so switching periods keeps the same label. Equal titles in different directories receive numbers in path order. Calendar navigation uses whole calendar dates. Weeks begin on Monday and the first and last weeks stop at the chart year's boundaries.

## Alternatives considered

Dividing session totals between creation and modification would invent activity on idle days. Sending individual request logs to the browser would disclose unnecessary data and require additional paging.

## Consequences

The new projection grows with the number of active day and model combinations. All-time totals retain usage with no date. Daily filters omit it and the dashboard reports the difference. A client and a remote Host in different time zones may disagree about which day is today. The dashboard shows recorded Host dates and uses the client's calendar for relative dates.

The [native integration test](../../../../apps/desktop/tests/fixtures/host-token-usage.rs) checks replacement and replay. The [Web scenario](../../../../apps/web/tests/usage-dashboard.e2e.ts) covers completed turns, directory selection and date filters.
